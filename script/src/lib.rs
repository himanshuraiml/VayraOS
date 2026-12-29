//! Scripts of web pages. The engine is QuickJS-ng (MIT licence, `quickjs/`, unchanged);
//! `dom.js` gives it the page: elements, events, timers and so on.
#![no_std]

extern crate alloc;
// Only the C code calls it.
#[cfg(vayra)]
extern crate vayra_clib;

use alloc::string::String;
use alloc::vec::Vec;

pub mod codes;
mod engine;
#[cfg(test)]
mod tests;

pub use engine::{Engine, Host};

/// Whether films of a kind can be shown, as `dom.js` gets it.
macro_rules! has {
    ($name:ident, $feature:literal) => {
        #[cfg(feature = $feature)]
        macro_rules! $name { () => { "true" }; }
        #[cfg(not(feature = $feature))]
        macro_rules! $name { () => { "false" }; }
    };
}
has!(h264, "h264");
has!(h265, "h265");

/// The objects of a page, for [`Engine::new`].
pub const DOM: &str = concat!("((hasH264, hasH265) => ", include_str!("dom.js"), ")(", h264!(), ", ", h265!(), ")\0");

/// Short names that a page gives to modules (its "import map").
#[derive(Default)]
pub struct Names(Vec<(String, String)>);

impl Names {
    /// From the text of [`codes::ask::NAMES`].
    pub fn new(text: &str) -> Self {
        let parts: Vec<&str> = text.split('\0').collect();
        Self(parts.chunks_exact(2).map(|p| (p[0].into(), p[1].into())).collect())
    }

    /// A name that ends with `/` stands for all that is below; the longest counts.
    pub fn find(&self, name: &str) -> Option<String> {
        if let Some(whole) = self.0.iter().find(|n| n.0 == name) {
            return Some(whole.1.clone());
        }
        let folder = self.0.iter().filter(|n| n.0.ends_with('/') && name.starts_with(&n.0)).max_by_key(|n| n.0.len())?;
        Some(folder.1.clone() + &name[folder.0.len()..])
    }
}
