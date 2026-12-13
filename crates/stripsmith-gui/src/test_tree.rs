//! Builders of element trees for unit tests.

use stripsmith_model::{
    Arrangement, AutoChild, AutoLayout, ElementKind, FrameProps, FreeChild, FreeRule, Node, Point,
    Size, SizeRule, Template,
};

/// Returns an empty template for Brother tape of `size` mm at 180 dpi.
pub fn template(size: f64) -> Template {
    stripsmith_app::new_template("t", size, 180).expect("Brother tape size")
}

/// Returns a free element of fixed size at `(x, y)`.
pub fn free(id: &str, b: [f64; 4], kind: ElementKind) -> FreeChild {
    FreeChild {
        position: Point::new(b[0], b[1]),
        size: Size::<FreeRule>::fixed(b[2], b[3]),
        node: Node::new(id, kind),
    }
}

/// Returns a free rectangle of fixed size at `(x, y)`.
pub fn rect(id: &str, b: [f64; 4]) -> FreeChild {
    free(id, b, ElementKind::Frame(FrameProps::rectangle()))
}

/// Returns a free frame of fixed size at `(x, y)` that places `children`
/// freely.
pub fn group(id: &str, b: [f64; 4], children: Vec<FreeChild>) -> FreeChild {
    free(
        id,
        b,
        ElementKind::Frame(FrameProps::container(Arrangement::Free { children })),
    )
}

/// Returns a free frame of fixed size at `(x, y)` whose `layout` places
/// `children`.
pub fn auto_group(
    id: &str,
    b: [f64; 4],
    layout: AutoLayout,
    children: Vec<AutoChild>,
) -> FreeChild {
    free(
        id,
        b,
        ElementKind::Frame(FrameProps::container(Arrangement::Auto {
            layout,
            children,
        })),
    )
}

/// Returns an element an auto layout places, with `size`.
pub fn auto(id: &str, size: Size<SizeRule>, kind: ElementKind) -> AutoChild {
    AutoChild {
        size,
        node: Node::new(id, kind),
    }
}
