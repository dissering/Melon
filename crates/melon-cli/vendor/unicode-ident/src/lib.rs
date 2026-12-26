
#![no_std]
#![doc(html_root_url = "https://docs.rs/unicode-ident/1.0.27")]
#![allow(
    clippy::doc_markdown,
    clippy::must_use_candidate,
    clippy::unreadable_literal
)]

#[rustfmt::skip]
mod tables;

pub use crate::tables::UNICODE_VERSION;
use crate::tables::{
    ASCII_CONTINUE, ASCII_START, CHUNK, LEAF, LEAF_CONTINUE, LEAF_START, TRIE_CONTINUE, TRIE_START,
    ZERO_CONTINUE, ZERO_START,
};

pub fn is_xid_start(ch: char) -> bool {
    if ch.is_ascii() {
        return ASCII_START & (1 << ch as u128) != 0;
    }
    let chunk = *TRIE_START
        .0
        .get(ch as usize / 8 / CHUNK)
        .unwrap_or(&TRIE_START.0[ZERO_START]);
    let offset = LEAF_START + chunk as usize * CHUNK / 2 + ch as usize / 8 % CHUNK;
    unsafe { LEAF.0.get_unchecked(offset) }.wrapping_shr(ch as u32 % 8) & 1 != 0
}

pub fn is_xid_continue(ch: char) -> bool {
    if ch.is_ascii() {
        return ASCII_CONTINUE & (1 << ch as u128) != 0;
    }
    let chunk = *TRIE_CONTINUE
        .0
        .get(ch as usize / 8 / CHUNK)
        .unwrap_or(&TRIE_CONTINUE.0[ZERO_CONTINUE]);
    let offset = LEAF_CONTINUE + chunk as usize * CHUNK / 2 + ch as usize / 8 % CHUNK;
    unsafe { LEAF.0.get_unchecked(offset) }.wrapping_shr(ch as u32 % 8) & 1 != 0
}
