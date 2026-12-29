//! A document as text, to give it to another program: for each element its parent (counted
//! from 1, 0 for none), its number, its tag and the attributes with their count; for each
//! text the same with an empty tag and the text. There is a zero character between all parts.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::html::{Document, Node, COMMENT, MAX_DEPTH, MAX_NODES};

const MAX_ATTRS: usize = 500;

impl Document {
    /// The numbers are the places in this document, as they would be without comments; those
    /// have the numbers after all others.
    pub fn to_records(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let (mut last, mut last_extra) = (0, self.nodes.len());
        for n in self.nodes.iter().skip(1) {
            let number = if n.tag == COMMENT || self.continues(n) { &mut last_extra } else { &mut last };
            *number += 1;
            let plain = |s: &str| s.replace('\0', "");
            out.extend([n.parent.to_string(), number.to_string(), plain(&n.tag)]);
            if n.tag.is_empty() {
                out.push(plain(&n.text));
            } else {
                out.push(n.attrs.len().to_string());
                out.extend(n.attrs.iter().flat_map(|(k, v)| [plain(k), plain(v)]));
            }
        }
        out.join("\0")
    }

    /// Whether a text would belong to the one before if there were no comments.
    fn continues(&self, n: &Node) -> bool {
        let before = self.nodes[n.parent].children[..n.place].iter().rev().map(|c| &self.nodes[*c]);
        n.tag.is_empty() && before.into_iter().find(|b| b.tag != COMMENT).is_some_and(|b| b.tag.is_empty())
    }

    /// The document and the numbers of its nodes. Whoever wrote the text may want to do
    /// harm: `None` if it is not in order.
    pub fn from_records(text: &str) -> Option<(Self, Vec<u32>)> {
        let mut doc = Self { nodes: Vec::from([Node::default()]), over: Vec::new() };
        let mut keys = Vec::from([0]);
        let mut depths = Vec::from([0]);
        let mut parts = text.split('\0');
        let mut first = parts.next().filter(|p| !p.is_empty());
        while let Some(parent) = first {
            let mut parent: usize = parent.parse().ok()?;
            let key = parts.next()?.parse().ok()?;
            let tag = parts.next()?;
            let mut node = Node { tag: tag.into(), ..Node::default() };
            if tag.is_empty() {
                node.text = parts.next()?.into();
            } else {
                let count: usize = parts.next()?.parse().ok().filter(|c| *c <= MAX_ATTRS)?;
                for _ in 0..count {
                    node.attrs.push((parts.next()?.into(), parts.next()?.into()));
                }
            }
            if parent >= doc.nodes.len() || parent > 0 && doc.nodes[parent].tag.is_empty() || doc.nodes.len() >= MAX_NODES {
                return None;
            }
            while depths[parent] >= MAX_DEPTH {
                parent = doc.nodes[parent].parent;
            }
            node.parent = parent;
            node.place = doc.nodes[parent].children.len();
            let n = doc.nodes.len();
            doc.nodes[parent].children.push(n);
            depths.push(depths[parent] + 1);
            doc.nodes.push(node);
            keys.push(key);
            first = parts.next();
        }
        Some((doc, keys))
    }
}
