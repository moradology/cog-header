# Releasing

## Fuzzing

`fuzz/` is a standalone `cargo-fuzz` crate (not published) with two targets:

- `grid_ifd_graph`: `parse_grids` under small `ParseLimits`; checks grid count and aggregate retained metadata stay within one budget.
- `sparse_equivalence`: drives a `HeaderBuffer` from an in-memory file and checks that requested ranges are sorted, disjoint and never already resident, that every round makes progress, and that the result equals `parse_cog`'s.

```sh
python3 fuzz/gen_seeds.py   # regenerate seeds (Classic/BigTIFF, II/MM, nested SubIFDs)
mkdir -p fuzz/corpus/grid_ifd_graph
cargo +nightly fuzz run grid_ifd_graph fuzz/corpus/grid_ifd_graph fuzz/seeds/grid_ifd_graph
```

## Release verification

Run the [oracle workflow](https://github.com/moradology/cog-header/actions/workflows/oracle.yml)
manually on the candidate revision before tagging. Require a successful
**Verify release candidate** job on that same commit and its `v*` tag before
publishing. The job requires the independent comparison to pass and runs
`cargo publish --dry-run`. It does not publish.

Keep reference versions pinned and inputs reproducible. When updating a
reference, review fixture differences and document any tolerance or intentional
deviation alongside the comparison.
