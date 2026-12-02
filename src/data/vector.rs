//! Vector/matrix trace grouping — declared shapes and element naming.
//!
//! A vector or matrix trace is a group of ordinary element traces under
//! canonical names: `name[i]` for vectors and `name[r,c]` (row-major) for
//! matrices. Groups only exist when their shape is *declared* — a trace
//! named `pos[3]` stays a plain trace until `RegisterVector` declares
//! `pos` — so ad-hoc `[i]` names never form accidental groups.

use crate::data::traces::TraceRef;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Declared shape of a vector or matrix trace group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VectorShape {
    /// 1-D group of `n` elements: `name[0]` … `name[n-1]`.
    Vector(usize),
    /// Row-major 2-D group: `name[0,0]` … `name[r-1,c-1]`.
    Matrix { rows: usize, cols: usize },
}

impl VectorShape {
    /// Shorthand for `VectorShape::Vector(n)`.
    pub fn vector(n: usize) -> Self {
        VectorShape::Vector(n)
    }

    /// Shorthand for `VectorShape::Matrix { rows, cols }`.
    pub fn matrix(rows: usize, cols: usize) -> Self {
        VectorShape::Matrix { rows, cols }
    }

    /// Total declared element count.
    pub fn len(&self) -> usize {
        match *self {
            VectorShape::Vector(n) => n,
            VectorShape::Matrix { rows, cols } => rows * cols,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Human label like `7` or `2×3`.
    pub fn label(&self) -> String {
        match *self {
            VectorShape::Vector(n) => format!("{n}"),
            VectorShape::Matrix { rows, cols } => format!("{rows}×{cols}"),
        }
    }
}

/// Parsed element index inside a group name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementIndex {
    /// `name[i]`
    Vector(usize),
    /// `name[r,c]` — row-major.
    Rc(usize, usize),
}

/// Canonical element trace name for vector element `i`.
pub fn element_name(base: &str, i: usize) -> TraceRef {
    TraceRef::new(format!("{base}[{i}]"))
}

/// Canonical element trace name for matrix element `(r, c)`.
pub fn element_name_rc(base: &str, r: usize, c: usize) -> TraceRef {
    TraceRef::new(format!("{base}[{r},{c}]"))
}

/// Canonical element name for flat position `k` in a declared shape
/// (row-major for matrices).
pub fn element_name_at(base: &str, shape: VectorShape, k: usize) -> TraceRef {
    match shape {
        VectorShape::Vector(_) => element_name(base, k),
        VectorShape::Matrix { cols, .. } => element_name_rc(base, k / cols, k % cols),
    }
}

/// Parse an element trace name: `base[i]` or `base[r,c]`.
///
/// Returns `(base, index)` on success. Any deviation from the strict
/// grammar (no brackets, empty base, non-numeric or empty indices, extra
/// dimensions) yields `None` so oddball names fall back to plain traces.
pub fn parse_element_name(name: &str) -> Option<(&str, ElementIndex)> {
    let inner_end = name.strip_suffix(']')?;
    let open = inner_end.rfind('[')?;
    let base = &inner_end[..open];
    if base.is_empty() {
        return None;
    }
    let idx = &inner_end[open + 1..];
    if idx.is_empty() {
        return None;
    }
    let parts: Vec<&str> = idx.split(',').collect();
    match parts.as_slice() {
        [i] => i
            .trim()
            .parse::<usize>()
            .ok()
            .map(|i| (base, ElementIndex::Vector(i))),
        [r, c] => match (r.trim().parse::<usize>(), c.trim().parse::<usize>()) {
            (Ok(r), Ok(c)) => Some((base, ElementIndex::Rc(r, c))),
            _ => None,
        },
        _ => None,
    }
}

/// One declared group: base name, shape, and the canonical element names.
#[derive(Debug, Clone)]
pub struct VectorGroup {
    pub base: TraceRef,
    pub shape: VectorShape,
    /// Canonical element names in index order (row-major for matrices).
    /// Entries exist for the whole declared size even before their data
    /// arrives — check `TracesCollection::contains_key` per element.
    pub elements: Vec<TraceRef>,
}

impl VectorGroup {
    fn new(base: &str, shape: VectorShape) -> Self {
        let elements = (0..shape.len())
            .map(|k| element_name_at(base, shape, k))
            .collect();
        Self {
            base: TraceRef::new(base),
            shape,
            elements,
        }
    }
}

/// Declared vector/matrix groups plus the element→base reverse index.
///
/// Lives on [`TracesCollection`](crate::data::traces::TracesCollection) so
/// element bookkeeping follows trace lifetimes.
#[derive(Debug, Default, Clone)]
pub struct VectorRegistry {
    groups: HashMap<TraceRef, VectorGroup>,
    /// Reverse index: canonical element name → base name.
    element_to_base: HashMap<TraceRef, TraceRef>,
}

impl VectorRegistry {
    /// Declare or re-declare a group. Re-declaring with a different shape
    /// rewrites the element list (stale reverse-index entries are dropped).
    pub fn declare(&mut self, base: &str, shape: VectorShape) {
        let base_ref = TraceRef::new(base);
        if let Some(old) = self.groups.remove(&base_ref) {
            for el in &old.elements {
                self.element_to_base.remove(el);
            }
        }
        let group = VectorGroup::new(base, shape);
        for el in &group.elements {
            self.element_to_base.insert(el.clone(), group.base.clone());
        }
        self.groups.insert(group.base.clone(), group);
    }

    /// Remove a declaration; element traces stay ordinary traces.
    pub fn unregister(&mut self, base: &TraceRef) {
        if let Some(old) = self.groups.remove(base) {
            for el in &old.elements {
                self.element_to_base.remove(el);
            }
        }
    }

    /// Drop every declaration (element traces stay ordinary traces).
    pub fn clear(&mut self) {
        self.groups.clear();
        self.element_to_base.clear();
    }

    /// The group declared under `base`, if any.
    pub fn group(&self, base: &TraceRef) -> Option<&VectorGroup> {
        self.groups.get(base)
    }

    pub fn groups(&self) -> impl Iterator<Item = &VectorGroup> {
        self.groups.values()
    }

    /// The group that owns element trace `name`, if `name` is a canonical
    /// element of a declared group.
    pub fn group_of(&self, name: &TraceRef) -> Option<&VectorGroup> {
        self.element_to_base
            .get(name)
            .and_then(|base| self.groups.get(base))
    }

    /// True when `name` is an element of a declared group.
    pub fn is_element(&self, name: &TraceRef) -> bool {
        self.element_to_base.contains_key(name)
    }

    /// Element's flat position within its group's declaration order, if
    /// `name` is a declared element.
    pub fn element_index(&self, name: &TraceRef) -> Option<usize> {
        let group = self.group_of(name)?;
        group.elements.iter().position(|el| el == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_vector_element() {
        assert_eq!(
            parse_element_name("pos[3]"),
            Some(("pos", ElementIndex::Vector(3)))
        );
        assert_eq!(
            parse_element_name("a b[10]"),
            Some(("a b", ElementIndex::Vector(10)))
        );
    }

    #[test]
    fn parse_matrix_element() {
        assert_eq!(
            parse_element_name("m[2,1]"),
            Some(("m", ElementIndex::Rc(2, 1)))
        );
        assert_eq!(
            parse_element_name("m[0, 5]"),
            Some(("m", ElementIndex::Rc(0, 5)))
        );
    }

    #[test]
    fn parse_rejects_non_element_names() {
        for name in [
            "pos", "pos[]", "pos[a]", "pos[1,2,3]", "pos[", "pos]", "[0]",
            "pos[1", "pos[-1]", "pos[1,]", "pos[,2]",
        ] {
            assert_eq!(parse_element_name(name), None, "{name}");
        }
    }

    #[test]
    fn element_name_roundtrip() {
        assert_eq!(element_name("pos", 3).as_str(), "pos[3]");
        assert_eq!(element_name_rc("m", 2, 1).as_str(), "m[2,1]");
        assert_eq!(
            element_name_at("m", VectorShape::Matrix { rows: 2, cols: 3 }, 4).as_str(),
            "m[1,1]"
        );
    }

    #[test]
    fn registry_declare_lookup_unregister() {
        let mut reg = VectorRegistry::default();
        reg.declare("pos", VectorShape::Vector(3));
        reg.declare("m", VectorShape::Matrix { rows: 2, cols: 2 });

        let pos = reg.group(&TraceRef::new("pos")).unwrap();
        assert_eq!(pos.elements.len(), 3);
        assert_eq!(pos.elements[2].as_str(), "pos[2]");

        // Reverse index resolves only declared elements.
        assert!(reg.is_element(&TraceRef::new("pos[0]")));
        assert!(reg.is_element(&TraceRef::new("m[1,0]")));
        assert!(!reg.is_element(&TraceRef::new("pos[7]")));
        assert!(!reg.is_element(&TraceRef::new("other[0]")));
        assert_eq!(reg.element_index(&TraceRef::new("m[0,1]")), Some(1));

        // Re-declare with a new shape: stale elements drop out.
        reg.declare("pos", VectorShape::Vector(2));
        assert!(!reg.is_element(&TraceRef::new("pos[2]")));
        assert!(reg.is_element(&TraceRef::new("pos[1]")));

        reg.unregister(&TraceRef::new("pos"));
        assert!(reg.group(&TraceRef::new("pos")).is_none());
        assert!(!reg.is_element(&TraceRef::new("pos[0]")));
    }
}
