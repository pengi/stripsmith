//! Arena tree of leaves and containers.

use crate::style::{Axis, ContainerStyle, Sizing};

/// Index of a node in a [`LayoutTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(usize);

impl NodeId {
    /// Returns the arena index of the node, dense from 0 in creation order.
    pub const fn index(self) -> usize {
        self.0
    }
}

#[derive(Debug, Clone)]
pub(crate) enum NodeKind<K> {
    Leaf(K),
    Container {
        style: ContainerStyle,
        children: Vec<NodeId>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Node<K> {
    pub(crate) kind: NodeKind<K>,
    pub(crate) sizing: Sizing,
    pub(crate) position: (f64, f64),
    pub(crate) parent: Option<NodeId>,
}

impl<K> Node<K> {
    pub(crate) fn position(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.position.0,
            Axis::Y => self.position.1,
        }
    }
}

/// Tree of layout nodes, built bottom-up: leaves first, then the containers
/// that hold them.
///
/// `K` is the caller's key for a leaf, passed back to [`Measure`] to size
/// the leaf's content. Each node has at most one parent; children always
/// have lower indices than their container, so the tree has no cycles.
///
/// [`Measure`]: crate::Measure
///
/// ```
/// use stripsmith_layout::{AutoLayout, LayoutTree, Sizing};
///
/// let mut tree = LayoutTree::new();
/// let a = tree.leaf("a", Sizing::hug());
/// let b = tree.leaf("b", Sizing::hug());
/// let row = tree.container(AutoLayout::horizontal(), Sizing::hug(), [a, b]);
/// assert_eq!(tree.children(row), &[a, b]);
/// assert_eq!(tree.parent(a), Some(row));
/// assert_eq!(tree.key(a), Some(&"a"));
/// ```
#[derive(Debug, Clone)]
pub struct LayoutTree<K> {
    pub(crate) nodes: Vec<Node<K>>,
}

impl<K> Default for LayoutTree<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K> LayoutTree<K> {
    /// Returns an empty tree.
    pub const fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// Returns the number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns whether the tree has no nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Adds a leaf whose content size comes from measuring `key`.
    pub fn leaf(&mut self, key: K, sizing: Sizing) -> NodeId {
        self.push(NodeKind::Leaf(key), sizing)
    }

    /// Adds a container holding `children` in order.
    ///
    /// # Panics
    ///
    /// Panics if a child is not in this tree or already has a parent.
    pub fn container(
        &mut self,
        style: impl Into<ContainerStyle>,
        sizing: Sizing,
        children: impl IntoIterator<Item = NodeId>,
    ) -> NodeId {
        let id = NodeId(self.nodes.len());
        let children: Vec<NodeId> = children.into_iter().collect();
        for &child in &children {
            let node = self
                .nodes
                .get_mut(child.0)
                .expect("[layout error]: Unknown child node");
            assert!(
                node.parent.is_none(),
                "[layout error]: Child node already attached to parent"
            );
            node.parent = Some(id);
        }
        self.push(
            NodeKind::Container {
                style: style.into(),
                children,
            },
            sizing,
        )
    }

    fn push(&mut self, kind: NodeKind<K>, sizing: Sizing) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node {
            kind,
            sizing,
            position: (0.0, 0.0),
            parent: None,
        });
        id
    }

    /// Sets the position of a node relative to its parent's origin. Only a
    /// free parent reads it; auto layout parents place children themselves.
    pub fn set_position(&mut self, node: NodeId, x: f64, y: f64) {
        self.nodes[node.0].position = (x, y);
    }

    /// Returns the position set by [`LayoutTree::set_position`], (0, 0) by
    /// default.
    pub fn position(&self, node: NodeId) -> (f64, f64) {
        self.nodes[node.0].position
    }

    /// Replaces the sizing rules of a node.
    pub fn set_sizing(&mut self, node: NodeId, sizing: Sizing) {
        self.nodes[node.0].sizing = sizing;
    }

    /// Returns the sizing rules of a node.
    pub fn sizing(&self, node: NodeId) -> Sizing {
        self.nodes[node.0].sizing
    }

    /// Returns the key of a leaf, or `None` for a container.
    pub fn key(&self, node: NodeId) -> Option<&K> {
        match &self.nodes[node.0].kind {
            NodeKind::Leaf(key) => Some(key),
            NodeKind::Container { .. } => None,
        }
    }

    /// Returns the style of a container, or `None` for a leaf.
    pub fn style(&self, node: NodeId) -> Option<&ContainerStyle> {
        match &self.nodes[node.0].kind {
            NodeKind::Leaf(_) => None,
            NodeKind::Container { style, .. } => Some(style),
        }
    }

    /// Replaces the style of a container; does nothing for a leaf.
    pub fn set_style(&mut self, node: NodeId, new_style: impl Into<ContainerStyle>) {
        if let NodeKind::Container { style, .. } = &mut self.nodes[node.0].kind {
            *style = new_style.into();
        }
    }

    /// Returns the children of a container in order; empty for a leaf.
    pub fn children(&self, node: NodeId) -> &[NodeId] {
        match &self.nodes[node.0].kind {
            NodeKind::Leaf(_) => &[],
            NodeKind::Container { children, .. } => children,
        }
    }

    /// Returns the container holding a node, if any.
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.nodes[node.0].parent
    }
}
