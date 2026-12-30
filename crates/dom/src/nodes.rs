//! Where the nodes of a document are kept.
//!
//! A node keeps its number for good, and no other one gets that number. So
//! whoever still has the number of a node that is gone finds an empty comment
//! outside of every tree, never something else. Nodes are kept in blocks, and
//! a block goes once all that was in it is gone.

use crate::{Node, NodeData};
use std::cell::Cell;
use std::ops::{Index, IndexMut};

const BITS: usize = 8;
const SIZE: usize = 1 << BITS;
/// The place of nodes that are gone.
const GONE: u32 = u32::MAX;

#[derive(Clone, Debug)]
pub(crate) struct Nodes {
    blocks: Vec<Vec<Node>>,
    /// How many nodes of each block are gone.
    gone: Vec<u16>,
    len: usize,
    /// How many are left.
    left: usize,
    empty: Box<Node>,
    /// Takes what is written to nodes that are gone.
    sink: Box<Node>,
}

fn nothing() -> Node {
    Node { parent: None, children: Vec::new(), data: NodeData::Comment(String::new()), place: Cell::new(GONE) }
}

impl Nodes {
    pub fn new() -> Nodes {
        Nodes { blocks: Vec::new(), gone: Vec::new(), len: 0, left: 0, empty: Box::new(nothing()), sink: Box::new(nothing()) }
    }
    /// How many nodes there ever were.
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn left(&self) -> usize {
        self.left
    }
    pub fn push(&mut self, n: Node) {
        if self.len % SIZE == 0 {
            // Small documents don't need a whole block.
            self.blocks.push(if self.len == 0 { Vec::new() } else { Vec::with_capacity(SIZE) });
            self.gone.push(0);
        }
        self.blocks[self.len >> BITS].push(n);
        self.len += 1;
        self.left += 1;
    }
    /// Empties the place of a node.
    pub fn free(&mut self, i: usize) {
        let b = i >> BITS;
        if self.blocks[b].get(i % SIZE).is_none_or(|n| n.place.get() == GONE) {
            return;
        }
        self.blocks[b][i % SIZE] = nothing();
        self.gone[b] += 1;
        self.left -= 1;
        if self.gone[b] as usize == SIZE {
            self.blocks[b] = Vec::new();
        }
    }
    /// The numbers of the nodes that may still be there.
    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.blocks.iter().enumerate().flat_map(|(b, l)| l.iter().enumerate().filter(|n| n.1.place.get() != GONE).map(move |(i, _)| (b * SIZE + i) as u32))
    }
}

impl Index<usize> for Nodes {
    type Output = Node;
    #[inline]
    fn index(&self, i: usize) -> &Node {
        self.blocks[i >> BITS].get(i % SIZE).unwrap_or(&self.empty)
    }
}
impl IndexMut<usize> for Nodes {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut Node {
        let b = &mut self.blocks[i >> BITS];
        if b.is_empty() {
            // Whatever is done to a node that is gone has no effect.
            *self.sink = nothing();
            return &mut self.sink;
        }
        &mut b[i % SIZE]
    }
}
