//! Auto layout engine in the style of Figma's auto layout: rows and columns
//! of children with gap, padding, justification and cross-axis alignment,
//! free containers with positioned children, and hug, fill and fixed sizing
//! per axis with min and max limits.
//!
//! The caller builds a [`LayoutTree`] of leaves and containers, then calls
//! [`compute`] with a [`Measure`] that sizes each leaf's content. Lengths
//! are plain `f64` in any unit; nothing is rounded. Negative and NaN
//! lengths count as 0.
//!
//! Coordinates grow rightwards and downwards. [`Layout`] holds each node's
//! rectangle relative to the root's top-left corner, and its first baseline
//! as an absolute y coordinate.
//!
//! ```
//! use stripsmith_layout::{
//!     Available, AutoLayout, LayoutTree, Measured, Sizing, compute,
//! };
//!
//! // Room name on line 1, rack and shelf on line 2.
//! let mut tree = LayoutTree::new();
//! let room = tree.leaf(30.0, Sizing::hug());
//! let rack = tree.leaf(12.0, Sizing::hug());
//! let shelf = tree.leaf(10.0, Sizing::hug());
//! let line2 = tree.container(AutoLayout::horizontal().with_gap(2.0), Sizing::hug(), [rack, shelf]);
//! let stack = tree.container(AutoLayout::vertical().with_gap(1.0), Sizing::hug(), [room, line2]);
//!
//! let mut measure = |width: &f64, _: Available| Measured::new(*width, 4.0).with_baseline(3.0);
//! let layout = compute(&tree, stack, Available::UNBOUNDED, &mut measure);
//!
//! let rect = layout.rect(stack).unwrap();
//! assert_eq!((rect.width, rect.height), (30.0, 9.0));
//! assert_eq!(layout.rect(shelf).unwrap().x, 14.0);
//! assert_eq!(layout.baseline(stack), Some(3.0));
//! ```

mod solve;
mod style;
mod tree;

#[cfg(test)]
mod tests;

pub use solve::{Available, Layout, Measure, Measured, Rect, compute};
pub use style::{
    Align, Arrangement, AutoLayout, ContainerStyle, Direction, Justify, Sides, SizeMode, SizeRule,
    Sizing,
};
pub use tree::{LayoutTree, NodeId};
