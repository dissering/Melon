
#[cfg(feature = "parsing")]
use crate::buffer::Cursor;
#[cfg(feature = "parsing")]
use crate::error::Result;
#[cfg(feature = "parsing")]
use crate::parse::ParseStream;
#[cfg(feature = "parsing")]
use crate::parse::Peek;
#[cfg(feature = "parsing")]
use crate::sealed::lookahead;
#[cfg(feature = "parsing")]
use crate::token::CustomToken;
use alloc::string::ToString;
use core::iter;
use proc_macro2::{Ident, Punct, Spacing, Span, TokenStream, TokenTree};

pub trait IdentExt: Sized + private::Sealed {
    #[cfg(feature = "parsing")]
    #[cfg_attr(docsrs, doc(cfg(feature = "parsing")))]
    fn parse_any(input: ParseStream) -> Result<Self>;

    #[cfg(feature = "parsing")]
    #[cfg_attr(docsrs, doc(cfg(feature = "parsing")))]
    #[allow(non_upper_case_globals)]
    const peek_any: private::PeekFn = private::PeekFn;

    fn unraw(&self) -> Ident;
}

impl IdentExt for Ident {
    #[cfg(feature = "parsing")]
    fn parse_any(input: ParseStream) -> Result<Self> {
        input.step(|cursor| match cursor.ident() {
            Some((ident, rest)) => Ok((ident, rest)),
            None => Err(cursor.error("expected ident")),
        })
    }

    fn unraw(&self) -> Ident {
        let string = self.to_string();
        if let Some(string) = string.strip_prefix("r#") {
            Ident::new(string, self.span())
        } else {
            self.clone()
        }
    }
}

#[cfg(feature = "parsing")]
impl Peek for private::PeekFn {
    type Token = private::IdentAny;
}

#[cfg(feature = "parsing")]
impl CustomToken for private::IdentAny {
    fn peek(cursor: Cursor) -> bool {
        cursor.ident().is_some()
    }

    fn display() -> &'static str {
        "identifier"
    }
}

#[cfg(feature = "parsing")]
impl lookahead::Sealed for private::PeekFn {}

pub(crate) trait TokenStreamExt {
    fn append(&mut self, token: TokenTree);
}

impl TokenStreamExt for TokenStream {
    fn append(&mut self, token: TokenTree) {
        self.extend(iter::once(token));
    }
}

pub(crate) trait PunctExt {
    fn new_spanned(ch: char, spacing: Spacing, span: Span) -> Self;
}

impl PunctExt for Punct {
    fn new_spanned(ch: char, spacing: Spacing, span: Span) -> Self {
        let mut punct = Punct::new(ch, spacing);
        punct.set_span(span);
        punct
    }
}

mod private {
    use proc_macro2::Ident;

    pub trait Sealed {}

    impl Sealed for Ident {}

    #[cfg(feature = "parsing")]
    pub struct PeekFn;

    #[cfg(feature = "parsing")]
    pub struct IdentAny;

    #[cfg(feature = "parsing")]
    impl Copy for PeekFn {}

    #[cfg(feature = "parsing")]
    impl Clone for PeekFn {
        fn clone(&self) -> Self {
            *self
        }
    }
}
