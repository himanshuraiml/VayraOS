//! What a page places by hand (`position`), and what is drawn above what.
//!
//! Layout leaves marks in the list of things to draw: around elements that others are placed
//! in, and where an element was that has no room of its own. Once everything else has its
//! place, these are laid out and the list is put into the order for drawing.

use alloc::vec::Vec;
use core::ops::Range;

use crate::layout::{shift, Clip, Item, Rect};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    /// Here starts an element that others can be placed in, or that is above others.
    /// `clip`: 1-based clip created by this element (0 if none), filled by `settle`.
    Open { node: usize, rect: Rect, layer: Layer, own: u8, clip: u32 },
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
    /// Clips created inside `items`, shifted along with them when scrolling.
    pub clips: Vec<u32>,
    pub how: Stay,
    pub rect: Rect,
    /// How far they are moved now.
    pub by: i32,
}

impl Stuck {
    /// Moves them for a page that is scrolled this far.
    pub fn scrolled(&mut self, items: &mut [Item], clips: &mut [Clip], to: i32) {
        let by = match self.how {
            Stay::Window => to,
            Stay::Until(top, end) => (to + top).min(end - self.rect.h).max(self.rect.y) - self.rect.y,
        };
        if by != self.by {
            let dy = by - self.by;
            shift(&mut items[self.items.clone()], 0, dy);
            for &id in &self.clips {
                if let Some(c) = id.checked_sub(1).and_then(|i| clips.get_mut(i as usize)) {
                    c.shift(0, dy);
                }
            }
            self.by = by;
        }
    }
}

#[derive(Default)]
struct Drawn {
    items: Vec<Item>,
    /// Parallel to `items` (empty while all items in this `Drawn` are unclipped).
    item_clips: Vec<u32>,
    /// 1-based clip ids created inside this subtree.
    clips: Vec<u32>,
    stuck: Vec<Stuck>,
}

impl Drawn {
    fn push(&mut self, item: Item, clip: u32) {
        self.items.push(item);
        if !self.item_clips.is_empty() || clip != 0 {
            self.item_clips.resize(self.items.len() - 1, 0);
            self.item_clips.push(clip);
        }
    }

    fn extend(&mut self, items: Vec<Item>, item_clips: Vec<u32>) {
        if items.is_empty() {
            return;
        }
        let by = self.items.len();
        self.items.extend(items);
        if !self.item_clips.is_empty() || !item_clips.is_empty() {
            self.item_clips.resize(by, 0);
            self.item_clips.extend(item_clips);
            self.item_clips.resize(self.items.len(), 0);
        }
    }

    fn add(&mut self, more: Self) {
        let by = self.items.len();
        self.extend(more.items, more.item_clips);
        self.clips.extend(more.clips);
        self.stuck.extend(more.stuck.into_iter().map(|s| Stuck { items: s.items.start + by..s.items.end + by, ..s }));
    }
}

/// Puts everything into the order in which it is drawn, keeping each item's clip index with it.
pub fn ordered(items: Vec<Item>, item_clips: Vec<u32>) -> (Vec<Item>, Vec<u32>, Vec<Stuck>) {
    let mut clips = item_clips.into_iter();
    let mut paired = items.into_iter().map(move |item| (item, clips.next().unwrap_or(0)));
    let all = context(&mut paired, 0);
    (all.items, all.item_clips, all.stuck)
}

/// Up to the end of an element. `own`: so many items belong to the element itself.
fn context(items: &mut impl Iterator<Item = (Item, u32)>, own: u8) -> Drawn {
    let mut layers = Vec::new();
    let mut inside = Drawn::default();
    collect(items, &mut inside, &mut layers);
    let keep = inside.items.len().min(own as usize);
    let rest_items = inside.items.split_off(keep);
    let rest_clips = if inside.item_clips.len() > keep {
        inside.item_clips.split_off(keep)
    } else {
        Vec::new()
    };
    layers.sort_by_key(|l: &(i32, Drawn)| l.0); // Those of the same height stay in order.
    let above = layers.split_off(layers.iter().position(|l| l.0 >= 0).unwrap_or(layers.len()));
    let mut out = Drawn { items: inside.items, item_clips: inside.item_clips, clips: inside.clips, stuck: Vec::new() };
    layers.into_iter().for_each(|l| out.add(l.1));
    out.extend(rest_items, rest_clips);
    above.into_iter().for_each(|l| out.add(l.1));
    out
}

fn collect(items: &mut impl Iterator<Item = (Item, u32)>, inside: &mut Drawn, layers: &mut Vec<(i32, Drawn)>) {
    while let Some((item, item_clip)) = items.next() {
        match item {
            Item::Mark(Mark::Close) => return,
            Item::Mark(Mark::Hole { .. }) => {}
            Item::Mark(Mark::Open { rect, layer, own, clip, .. }) => match layer {
                Layer::None => {
                    if clip != 0 {
                        inside.clips.push(clip);
                    }
                    collect(items, inside, layers);
                }
                Layer::Auto => {
                    let at = layers.len();
                    layers.push((0, Drawn::default()));
                    let mut new = Drawn::default();
                    if clip != 0 {
                        new.clips.push(clip);
                    }
                    collect(items, &mut new, layers);
                    layers[at].1 = new;
                }
                Layer::Own(z, stay) => {
                    let mut new = context(items, own);
                    if clip != 0 {
                        new.clips.push(clip);
                    }
                    if let Some(how) = stay {
                        new.stuck = Vec::from([Stuck { items: 0..new.items.len(), clips: new.clips.clone(), how, rect, by: 0 }]);
                    }
                    layers.push((z, new));
                }
            },
            item => inside.push(item, item_clip),
        }
    }
}
