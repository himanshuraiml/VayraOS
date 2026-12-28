//! What a page places by hand (`position`), and what is drawn above what.
//!
//! Layout leaves marks in the list of things to draw: around elements that others are placed
//! in, and where an element was that has no room of its own. Once everything else has its
//! place, these are laid out and the list is put into the order for drawing.

use alloc::vec::Vec;
use core::mem;
use core::ops::Range;

use crate::layout::{shift, Item, Rect};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    /// Here starts an element that others can be placed in, or that is above others.
    Open { node: usize, rect: Rect, layer: Layer, own: u8 },
    Close,
    /// An element that is placed by hand would be here, with this much room.
    Hole { node: usize, x: i32, y: i32, room: i32 },
}

/// How an element is drawn compared with what is around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layer {
    /// In its place.
    None,
    /// Above that, but what is in it can be above other elements.
    Auto,
    /// With all that is in it.
    Own(i32, Option<Stay>),
}

/// What does not move with the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stay {
    Window,
    /// So far from the top of the window, but not below the second one, which is a place on
    /// the page.
    Until(i32, i32),
}

/// Some of the items of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Stuck {
    pub items: Range<usize>,
    pub how: Stay,
    pub rect: Rect,
    /// How far they are moved now.
    pub by: i32,
}

impl Stuck {
    /// Moves them for a page that is scrolled this far.
    pub fn scrolled(&mut self, items: &mut [Item], to: i32) {
        let by = match self.how {
            Stay::Window => to,
            Stay::Until(top, end) => (to + top).min(end - self.rect.h).max(self.rect.y) - self.rect.y,
        };
        if by != self.by {
            shift(&mut items[self.items.clone()], 0, by - self.by);
            self.by = by;
        }
    }
}

#[derive(Default)]
struct Drawn {
    items: Vec<Item>,
    stuck: Vec<Stuck>,
}

impl Drawn {
    fn add(&mut self, more: Self) {
        let by = self.items.len();
        self.items.extend(more.items);
        self.stuck.extend(more.stuck.into_iter().map(|s| Stuck { items: s.items.start + by..s.items.end + by, ..s }));
    }
}

/// Puts everything into the order in which it is drawn.
pub fn ordered(items: Vec<Item>) -> (Vec<Item>, Vec<Stuck>) {
    let all = context(&mut items.into_iter(), 0);
    (all.items, all.stuck)
}

/// Up to the end of an element. `own`: so many items belong to the element itself.
fn context(items: &mut impl Iterator<Item = Item>, own: u8) -> Drawn {
    let mut layers = Vec::new();
    let mut inside = Vec::new();
    collect(items, &mut inside, &mut layers);
    let rest = inside.split_off(inside.len().min(own as usize));
    layers.sort_by_key(|l: &(i32, Drawn)| l.0); // Those of the same height stay in order.
    let above = layers.split_off(layers.iter().position(|l| l.0 >= 0).unwrap_or(layers.len()));
    let mut out = Drawn { items: inside, stuck: Vec::new() };
    layers.into_iter().for_each(|l| out.add(l.1));
    out.items.extend(rest);
    above.into_iter().for_each(|l| out.add(l.1));
    out
}

fn collect(items: &mut impl Iterator<Item = Item>, inside: &mut Vec<Item>, layers: &mut Vec<(i32, Drawn)>) {
    while let Some(item) = items.next() {
        match item {
            Item::Mark(Mark::Close) => return,
            Item::Mark(Mark::Hole { .. }) => {}
            Item::Mark(Mark::Open { rect, layer, own, .. }) => match layer {
                Layer::None => collect(items, inside, layers),
                Layer::Auto => {
                    let at = layers.len();
                    layers.push((0, Drawn::default()));
                    let mut new = Vec::new();
                    collect(items, &mut new, layers);
                    layers[at].1.items = mem::take(&mut new);
                }
                Layer::Own(z, stay) => {
                    let mut new = context(items, own);
                    if let Some(how) = stay {
                        new.stuck = Vec::from([Stuck { items: 0..new.items.len(), how, rect, by: 0 }]);
                    }
                    layers.push((z, new));
                }
            },
            item => inside.push(item),
        }
    }
}
