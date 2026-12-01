# Vector & Matrix Trace Support — Implementation Plan

Goal: first-class vector/matrix traces in liveplot — numbered elements,
collapsible sidebar groups with bulk style/palette/visibility controls,
auto-split into per-element scopes, and vector/matrix math in the math panel.

## Decisions locked with the user

| Question | Decision |
|---|---|
| Element naming | `name[i]` vectors, `name[r,c]` matrices (row-major) |
| Unequal-length vector math | **Error** — def marked invalid with a clear message |
| Implicit groups | **No** — a group exists only when its shape is *declared* |
| Split layout | **Ask each time** — split action opens a Tabs/Grid dialog |

## Guiding design decision: elements are ordinary traces

**A vector trace is a naming convention + declared metadata, not a new data
type.** Elements are normal `TraceData` under canonical names:

- Vector: `name[0]`, `name[1]`, …, `name[n-1]`
- Matrix: `name[0,0]`, `name[0,1]`, …, `name[r-1,c-1]` (row-major)

Rationale: every existing subsystem — ingestion (`PlotCommand`), ring buffers,
decimation/envelope/density caches, snapshots, `trace_order`/`xy_pairs`,
legend, measurements, markers, FFT, volcano upload, export, persistence —
already works per-trace. A typed multi-buffer trace would touch all of them.

Because groups are **declared** (not inferred from names), an element-shaped
name like `pos[3]` arriving on its own stays a plain trace until a
`RegisterVector` declares `pos` — this keeps ad-hoc `[i]` names from forming
accidental groups.

## Phase 1 — Core model (`src/data/vector.rs`, new)

```rust
pub enum VectorShape { Vector(usize), Matrix { rows: usize, cols: usize } }

pub struct VectorGroup {
    pub base: TraceRef,          // "pos"
    pub shape: VectorShape,
    /// elements in index order — matrix is row-major: [0,0],[0,1],…
    pub elements: Vec<TraceRef>, // full size; presence checked against traces
}

pub struct VectorRegistry { /* base -> VectorGroup */ }
```

- `parse_element_name("pos[3]") -> Option<(base, indices)>` — strict suffix
  grammar: `base[d]` or `base[r,c]`.
- `element_name(base, i)` / `element_name_rc(base, r, c)` — canonical naming
  used everywhere (sink helpers, math outputs, split scopes).
- `VectorRegistry::declare(base, shape)` — called from the new
  `PlotCommand::RegisterVector` handler (Phase 2) and the UI ("declare
  vector" affordance); `unregister(base)` for removal.
- `group(base)`, `groups()`, `group_of(trace) -> Option<&VectorGroup>` —
  `group_of` resolves only when the trace name matches a *declared* base's
  element pattern.
- Registry lives on `TracesCollection` (owner of trace lifetimes); rebuilt/
  pruned when bases are declared/undeclared or element traces are removed —
  `group_of` on a missing element reports the element as "pending" so the
  sidebar can show `pos (3/7 elements arrived)`.
- Ordering: elements sort by parsed index — `pos[10]` after `pos[2]`.

## Phase 2 — Ingestion API (`src/sink.rs`, `PlotCommand`, proto optional)

- New wire command (backward-compatible addition at the end of the enum):

```rust
PlotCommand::RegisterVector {
    base: String,
    shape: VectorShapeWire,   // { Vector(n) | Matrix(r, c) }
    info: Option<String>,
}
```

  handled in `TracesCollection::update()` → `registry.declare(...)`.
  Element traces register through the existing `RegisterTrace` path.
- `PlotSink::create_vector_trace(name, n, info) -> Vec<Trace>` — sends
  `RegisterVector` + `RegisterTrace` for each element;
  `create_matrix_trace(name, r, c, info)`.
- `Trace::send_vector_point(t, values: &[f64])` / `send_vector_points` —
  fans out to element ids; length must match declared shape (debug-assert +
  truncate/pad policy: log-and-clamp).
- gRPC: mirror `RegisterVector` into the proto if the grpc feature should
  expose it; parquet import can synthesize declarations from `name[i]`
  column families.

## Phase 3 — Traces sidebar groups (`src/panels/traces_ui.rs`)

`TracesDelegate` gets a row model instead of a flat trace list:

```rust
enum Row { Group { base: TraceRef, collapsed: bool, shape: VectorShape },
           Element { group: TraceRef, name: TraceRef, depth: u8 },
           Plain { name: TraceRef } }
```

- Group header row: collapse arrow, `pos (5/7)` label (arrived/declared),
  bulk controls.
- Element rows: indented, shown as `[3]` (canonical name stays `pos[3]` in
  legends/tooltips); full per-element editing (drag, look editor, offset).
- Collapse state in `TracesPanel` (`HashSet<TraceRef>`) — persistable via
  existing panel-state serde.
- Bulk controls on the group header:
  - **Eye**: toggle `TraceLook.visible` for all *arrived* elements + sync
    each scope's `legend_hidden_items` (same write path as single-trace eye).
  - **Palette**: recolor just the group's elements — refactor
    `TracesCollection::recolor_using_palette()` into
    `recolor_group(&elements, palette)`; schemes from `ColorSchemePanel`'s
    built-in/custom palettes.
  - **Style-all**: apply `TraceLook` fields (width/marker/points) to all
    elements — existing look editor + "apply to group" flag.
  - **Split…** button → Phase 4 dialog.
- `TraceSelection`/`DragPayload`: group header selectable as a unit
  (dragging a group onto a scope moves all arrived elements); shift-range
  selection respects expanded state.
- Undeclared `name[i]` traces render as plain rows — no regression.

## Phase 4 — Auto-split to scopes (`src/panels/liveplot_ui.rs`)

`LiveplotPanel::split_vector_groups(bases: &[TraceRef], layout: SplitLayout)`:

```rust
enum SplitLayout { Tabs, Grid }
```

- UI: group-header "Split…" button opens a small dialog — layout choice
  (Tabs/Grid), checkbox "remove elements from original scope", optional
  "link x-axes".
- N = declared group size (all selected groups must share N; matrices split
  row-major into r×c scopes).
- Scope *i* gets `group_a[i]`, `group_b[i]`, … in `trace_order`; named
  `pos[0]`, `pos[1]`, … (multi-group: `el [3]` / `element 3`).
- `Tabs`: `insert_tab_tile` with all panes (existing `add_scope` path,
  looped).
- `Grid`: nested `Linear` containers, factorization closest to square
  (2×4 for 7-8, 3×3 for 9).
- Style coherence: element *i* keeps a consistent `TraceLook` across scopes
  (copy from source group look / group palette).
- Optional x-axis linking via the existing `pending_view_change` /
  linked-pan machinery.

## Phase 5 — Vector/matrix math

### 5a. Structured kinds (`src/data/math.rs`)

New `MathKind` variant (serde-compat: appended variant; old files load):

```rust
MathKind::VectorOp { op: VectorOp, a: TraceRef, b: Option<TraceRef> }

pub enum VectorOp {
    ElementWise { kind: EwOp },                     // v[i] ∘ w[i]
    ScalarBroadcast { kind: EwOp, scalar_side: Side }, // v[i] ∘ s / s ∘ v[i]
    Dot,                                            // Σ v[i]·w[i] → scalar
    Cross,                                          // 3-vectors → 3-vector
    Norm,                                           // ||v|| → scalar
    MatMul,                                         // (r×k)·(k×c) → r×c
    Transpose,                                      // (r×c) → (c×r)
    ElementIndex { index: usize },                  // v[i] → scalar
}
pub enum EwOp { Add, Sub, Mul, Div }
```

- `compute_math_trace` expands over `registry.group(base)` elements —
  element-wise ops run the existing `union_times`/`interpolate_value_at`
  per element; Dot/Norm fold to a scalar series.
- **Shape rule**: `ElementWise`/`Dot`/`Cross`/`MatMul` require compatible
  shapes — **mismatch → def marked invalid** with a descriptive status
  (decided: error, never truncate/broadcast silently).
- **Multi-output**: `MathTrace` gains `outputs: Vec<TraceRef>`
  (`out[0]..out[n-1]` / `out[r,c]`). The update loop writes each computed
  element into `TracesCollection`; the output registers in
  `VectorRegistry` (auto-declared with the produced shape) so results are
  groupable/splittable like input vectors.
- Stateful ops stay scalar-only for now (Filter/Integrate/MinMax apply to
  element traces individually).

### 5b. Expression language (`src/data/expr.rs`) — later increment

- `enum Value { Scalar(f64), Vector(Vec<f64>) }`; `eval_ctx` returns `Value`.
- `{name}` → `Value::Vector` when `name` is a declared group base.
- Broadcast: `v ∘ s` elementwise, `v ∘ w` elementwise (**equal length,
  else error**), `s ∘ v` elementwise.
- Functions: `dot`, `cross`, `norm`, `elem(v,i)`, `matmul`, `transpose`,
  `len`.
- `Value::Vector` result → auto-declared output vector group; scalar →
  trace as today.

### 5c. Math UI (`src/panels/math_ui.rs`)

- Input pickers list declared groups as single entries (`pos (7)`)
  alongside scalar traces; selecting a group marks the op vector-valued.
- Per-op pickers: ElementWise = vector+vector or vector+scalar,
  Dot/Cross = two vectors, ElementIndex adds an index field,
  MatMul/Transpose for matrices.
- Preview: `pos ⊙ vel → pos·vel[0..6] (7 outputs)`.
- Scalar kinds keep working unchanged.

## Phase 6 — Ripple-through audit

- **XY scopes**: "auto-pair vector elements" — `x[i] × y[i]` for equal-size
  declared groups (extends `rebuild_xy_pairs_from_trace_order`).
- **FFT panel**: `pos[0] FFT` … grouped in the FFT sidebar; per-element or
  group FFT toggle.
- **Legend** (`scope_legend.rs`): group header row — one eye toggles all
  elements via `legend_hidden_items`.
- **Measurements/markers**: unchanged (elements are valid `catch_trace`s).
- **Export**: elements export as `pos[i]` columns — document; optional
  grouped-column metadata later.
- **Persistence**: **declared shapes must persist** (registry state +
  collapsed-group set) — new serde field on the saved layout/config.
- **Volcano backend**: elements upload as ordinary traces — works as-is.
- **Hotkeys**: hide/show applies to selection — group selection covered by
  Phase 3.

## Phase 7 — Tests & docs

- Unit: `parse_element_name` (vec/mat/invalid), `element_name` roundtrip,
  registry declare/pending/prune, index ordering.
- e2e: declared group → collapsible sidebar row; bulk hide toggles
  `legend_hidden_items`; group palette recolors elements only; split → N
  scopes with correct `trace_order`s (egui + volcano); `ElementWise`/`Dot`/
  `Broadcast` correctness on union grids; shape-mismatch error path.
- User docs: naming convention, `RegisterVector`, sink helpers, math ops.

## Suggested commit order

1. `data/vector.rs` + `PlotCommand::RegisterVector` + tests
2. sink vector/matrix helpers
3. sidebar grouping + bulk ops
4. scope auto-split dialog
5. `MathKind::VectorOp` + math UI
6. expr `Value` generalization
7. XY auto-pair / FFT grouping / persistence / docs
