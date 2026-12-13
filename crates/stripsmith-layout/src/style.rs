//! Sizing rules and container styles.

/// Axis of the layout plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    pub(crate) const BOTH: [Axis; 2] = [Axis::X, Axis::Y];

    pub(crate) const fn index(self) -> usize {
        match self {
            Axis::X => 0,
            Axis::Y => 1,
        }
    }
}

/// Returns `v` when finite and positive, else 0.
pub(crate) fn non_negative(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Returns `v` when finite, else 0.
pub(crate) fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// Sizing behaviour of a node along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SizeMode {
    /// Takes the size of the content: the measured size of a leaf, or the
    /// extent of a container's children plus padding.
    #[default]
    Hug,
    /// Takes the space the parent offers: an equal share of the remaining
    /// space on the parent's main axis, the parent's inner size on its cross
    /// axis or in a free parent. While the parent hugs on that axis, counts
    /// with its content size towards the parent's size, then takes the
    /// parent's space: at least its content size on the main axis, plus a
    /// share of any space a parent minimum adds.
    Fill,
    /// Takes the given length.
    Fixed(f64),
}

/// Sizing rule of a node along one axis: a [`SizeMode`] and optional limits.
///
/// Negative and NaN lengths count as 0. When `min` exceeds `max`, `min` wins.
///
/// ```
/// use stripsmith_layout::SizeRule;
///
/// let rule = SizeRule::fill().with_min(10.0).with_max(40.0);
/// assert_eq!(rule.min, Some(10.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SizeRule {
    pub mode: SizeMode,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl SizeRule {
    /// Returns a [`SizeMode::Hug`] rule without limits.
    pub const fn hug() -> Self {
        Self::new(SizeMode::Hug)
    }

    /// Returns a [`SizeMode::Fill`] rule without limits.
    pub const fn fill() -> Self {
        Self::new(SizeMode::Fill)
    }

    /// Returns a [`SizeMode::Fixed`] rule without limits.
    pub const fn fixed(length: f64) -> Self {
        Self::new(SizeMode::Fixed(length))
    }

    /// Returns a rule with the given mode and no limits.
    pub const fn new(mode: SizeMode) -> Self {
        Self {
            mode,
            min: None,
            max: None,
        }
    }

    /// Returns the rule with a lower limit.
    #[must_use]
    pub const fn with_min(mut self, min: f64) -> Self {
        self.min = Some(min);
        self
    }

    /// Returns the rule with an upper limit.
    #[must_use]
    pub const fn with_max(mut self, max: f64) -> Self {
        self.max = Some(max);
        self
    }

    /// Clamps `length` to the limits, with `min` taking precedence over `max`.
    pub(crate) fn clamp(&self, length: f64) -> f64 {
        let mut v = non_negative(length);
        if let Some(max) = self.max.filter(|m| !m.is_nan()) {
            v = v.min(max);
        }
        if let Some(min) = self.min {
            v = v.max(non_negative(min));
        }
        v.max(0.0)
    }
}

/// Sizing rules of a node along both axes.
///
/// ```
/// use stripsmith_layout::{SizeRule, Sizing};
///
/// let sizing = Sizing::new(SizeRule::fill(), SizeRule::hug());
/// assert_eq!(sizing.vertical, SizeRule::hug());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sizing {
    pub horizontal: SizeRule,
    pub vertical: SizeRule,
}

impl Sizing {
    /// Returns sizing with the given horizontal and vertical rules.
    pub const fn new(horizontal: SizeRule, vertical: SizeRule) -> Self {
        Self {
            horizontal,
            vertical,
        }
    }

    /// Returns sizing that hugs on both axes.
    pub const fn hug() -> Self {
        Self::new(SizeRule::hug(), SizeRule::hug())
    }

    /// Returns sizing that fills on both axes.
    pub const fn fill() -> Self {
        Self::new(SizeRule::fill(), SizeRule::fill())
    }

    /// Returns sizing with a fixed width and height.
    pub const fn fixed(width: f64, height: f64) -> Self {
        Self::new(SizeRule::fixed(width), SizeRule::fixed(height))
    }

    pub(crate) const fn rule(&self, axis: Axis) -> &SizeRule {
        match axis {
            Axis::X => &self.horizontal,
            Axis::Y => &self.vertical,
        }
    }
}

/// Lengths on the four sides of a box.
///
/// ```
/// use stripsmith_layout::Sides;
///
/// let padding = Sides::symmetric(2.0, 1.0);
/// assert_eq!((padding.left, padding.top), (2.0, 1.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sides {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Sides {
    /// Returns sides with the same length everywhere.
    pub const fn all(length: f64) -> Self {
        Self::symmetric(length, length)
    }

    /// Returns sides with `horizontal` on left and right and `vertical` on
    /// top and bottom.
    pub const fn symmetric(horizontal: f64, vertical: f64) -> Self {
        Self {
            left: horizontal,
            right: horizontal,
            top: vertical,
            bottom: vertical,
        }
    }

    pub(crate) fn start(&self, axis: Axis) -> f64 {
        non_negative(match axis {
            Axis::X => self.left,
            Axis::Y => self.top,
        })
    }

    pub(crate) fn end(&self, axis: Axis) -> f64 {
        non_negative(match axis {
            Axis::X => self.right,
            Axis::Y => self.bottom,
        })
    }
}

/// Main axis of an auto layout container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    /// Places children left to right.
    #[default]
    Horizontal,
    /// Places children top to bottom.
    Vertical,
}

impl Direction {
    pub(crate) const fn axis(self) -> Axis {
        match self {
            Direction::Horizontal => Axis::X,
            Direction::Vertical => Axis::Y,
        }
    }
}

/// Distribution of free space along the main axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    /// Adds the free space evenly between children, on top of the gap. With
    /// a single child, behaves as [`Justify::Start`].
    SpaceBetween,
}

/// Placement of children along the cross axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    /// Aligns first baselines in a horizontal container; a child without a
    /// baseline aligns its bottom edge instead. Behaves as [`Align::Start`]
    /// in a vertical container.
    Baseline,
}

/// Stack layout of a container: children in a row or column.
///
/// ```
/// use stripsmith_layout::{Align, AutoLayout, Justify, Sides};
///
/// let row = AutoLayout::horizontal()
///     .with_gap(2.0)
///     .with_padding(Sides::all(1.0))
///     .with_justify(Justify::SpaceBetween)
///     .with_align(Align::Baseline);
/// assert_eq!(row.gap, 2.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AutoLayout {
    pub direction: Direction,
    /// Space between adjacent children along the main axis.
    pub gap: f64,
    pub padding: Sides,
    pub justify: Justify,
    pub align: Align,
}

impl AutoLayout {
    /// Returns a row with no gap, no padding, and start justification and
    /// alignment.
    pub const fn horizontal() -> Self {
        Self::new(Direction::Horizontal)
    }

    /// Returns a column with no gap, no padding, and start justification and
    /// alignment.
    pub const fn vertical() -> Self {
        Self::new(Direction::Vertical)
    }

    /// Returns a stack in the given direction with no gap, no padding, and
    /// start justification and alignment.
    pub const fn new(direction: Direction) -> Self {
        Self {
            direction,
            gap: 0.0,
            padding: Sides::symmetric(0.0, 0.0),
            justify: Justify::Start,
            align: Align::Start,
        }
    }

    /// Returns the layout with the given gap.
    #[must_use]
    pub const fn with_gap(mut self, gap: f64) -> Self {
        self.gap = gap;
        self
    }

    /// Returns the layout with the given padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Sides) -> Self {
        self.padding = padding;
        self
    }

    /// Returns the layout with the given main-axis justification.
    #[must_use]
    pub const fn with_justify(mut self, justify: Justify) -> Self {
        self.justify = justify;
        self
    }

    /// Returns the layout with the given cross-axis alignment.
    #[must_use]
    pub const fn with_align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }
}

/// Placement scheme of a container's children.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Arrangement {
    /// Places each child at its own position, relative to the container's
    /// origin. A free container has no padding.
    #[default]
    Free,
    /// Stacks children in a row or column.
    Auto(AutoLayout),
}

/// Style of a container node.
///
/// ```
/// use stripsmith_layout::{Arrangement, AutoLayout, ContainerStyle};
///
/// let style = ContainerStyle::from(AutoLayout::vertical());
/// assert!(matches!(style.layout, Arrangement::Auto(_)));
/// assert_eq!(ContainerStyle::free().layout, Arrangement::Free);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ContainerStyle {
    pub layout: Arrangement,
}

impl ContainerStyle {
    /// Returns the style of a free container.
    pub const fn free() -> Self {
        Self {
            layout: Arrangement::Free,
        }
    }

    /// Returns the style of an auto layout container.
    pub const fn auto(layout: AutoLayout) -> Self {
        Self {
            layout: Arrangement::Auto(layout),
        }
    }
}

impl From<AutoLayout> for ContainerStyle {
    fn from(layout: AutoLayout) -> Self {
        Self::auto(layout)
    }
}
