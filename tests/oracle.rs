//! Differential oracle: compares `cog-header` against GDAL GTiff (+ libtiff block tags) and
//! tifffile on generated fixtures. See `oracle/README.md`.
//!
//! Skipped (passes trivially) unless `COG_ORACLE_DIR` points at a directory produced by
//! `oracle/gen_oracle.py`; `oracle/run.sh` does both steps. When set, a missing or empty
//! directory is a failure, so CI cannot silently skip.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use cog_header::{CogIndex, Ifd, ParseLimits, TiffError, TileLocation, parse_cog, parse_grids};

type Fields = BTreeMap<String, String>;

fn f(v: f64) -> String {
    format!("{v:?}")
}

fn transform_str(ifd: &Ifd) -> Option<String> {
    let a = ifd.transform()?.affine().to_gdal();
    Some(a.iter().map(|&v| f(v)).collect::<Vec<_>>().join(" "))
}

fn blocks(out: &mut Fields, prefix: &str, ifd: &Ifd) {
    emit_blocks(
        out,
        prefix,
        ifd.tile_grid(),
        ifd.plane_count(),
        |x, y, band| ifd.tile(x, y, band),
    );
}

fn emit_blocks(
    out: &mut Fields,
    prefix: &str,
    (across, down): (u32, u32),
    planes: u16,
    tile: impl Fn(u32, u32, u16) -> Result<TileLocation, TiffError>,
) {
    for band in 0..planes {
        for ty in 0..down {
            for tx in 0..across {
                let v = match tile(tx, ty, band) {
                    Ok(TileLocation::Data(r)) => format!("{} {}", r.start(), r.len()),
                    Ok(TileLocation::Sparse) => "sparse".to_owned(),
                    Err(e) => format!("error: {e}"),
                };
                out.insert(format!("{prefix}.tile.{tx}.{ty}.{band}"), v);
            }
        }
    }
}

fn common(out: &mut Fields, index: &CogIndex) {
    out.insert("variant".into(), index.variant().to_string());
    out.insert("byte_order".into(), index.byte_order().to_string());
}

fn actual_cog(index: &CogIndex) -> Fields {
    let mut o = Fields::new();
    common(&mut o, index);
    let keys = index.geo_keys();
    for (name, value) in [
        ("GTModelTypeGeoKey", keys.model_type),
        ("GTRasterTypeGeoKey", keys.raster_type),
        ("GeographicTypeGeoKey", keys.geographic_type),
        ("ProjectedCSTypeGeoKey", keys.projected_cs_type),
    ] {
        o.insert(
            name.into(),
            value.map_or_else(|| "none".into(), |v| v.to_string()),
        );
    }
    o.insert("levels".into(), index.levels().len().to_string());
    o.insert(
        "georef".into(),
        if index.full_res().transform().is_some() {
            "affine"
        } else {
            "none"
        }
        .into(),
    );
    o.insert(
        "epsg".into(),
        index.epsg().map_or("none".into(), |e| e.to_string()),
    );
    o.insert(
        "nodata".into(),
        index
            .nodata()
            .and_then(|n| n.as_f64())
            .map_or("none".into(), f),
    );
    o.insert("bands".into(), index.bands().len().to_string());
    for (i, b) in index.bands().enumerate() {
        o.insert(format!("band.{i}.scale"), f(b.scale()));
        o.insert(format!("band.{i}.offset"), f(b.offset()));
        o.insert(format!("band.{i}.description"), b.description().to_owned());
    }
    let full = index.full_res();
    let dtype = full.layout().sample_type().to_string();
    o.insert(
        "dtype".into(),
        dtype.split(' ').next().unwrap_or_default().to_owned(),
    );
    for (i, l) in index.levels().enumerate() {
        let p = format!("level.{i}");
        o.insert(
            format!("{p}.size"),
            format!("{} {}", l.size().0, l.size().1),
        );
        let (bw, bh) = l.layout().block_size();
        o.insert(format!("{p}.block"), format!("{bw} {bh}"));
        o.insert(format!("{p}.chunking"), l.layout().chunking().to_string());
        o.insert(
            format!("{p}.planar"),
            l.layout().planar_config().to_string(),
        );
        o.insert(
            format!("{p}.compression"),
            l.layout().compression().tiff_code().to_string(),
        );
        if let Some(t) = transform_str(l) {
            o.insert(format!("{p}.transform"), t);
        }
        blocks(&mut o, &p, l);

        let mp = format!("{p}.mask");
        if let Some(mask) = l.mask() {
            let (w, h) = mask.size();
            let (bw, bh) = mask.layout().block_size();
            o.insert(format!("{mp}.size"), format!("{w} {h}"));
            o.insert(format!("{mp}.block"), format!("{bw} {bh}"));
            o.insert(
                format!("{mp}.chunking"),
                mask.layout().chunking().to_string(),
            );
            emit_blocks(&mut o, &mp, mask.tile_grid(), 1, |x, y, _| mask.tile(x, y));
            o.insert(mp, "yes".into());
        } else {
            o.insert(mp, "no".into());
        }
    }
    o
}

fn actual_grids(bytes: &[u8]) -> Fields {
    let grids = parse_grids(bytes, &ParseLimits::default()).expect("parse_grids");
    let mut o = Fields::new();
    common(&mut o, grids[0].index());
    o.insert("grids".into(), grids.len().to_string());
    for (n, g) in grids.iter().enumerate() {
        let p = format!("grid.{n}");
        let ifd = g.index().full_res();
        o.insert(
            format!("{p}.parent"),
            g.parent().map_or("none".into(), |x| x.to_string()),
        );
        o.insert(
            format!("{p}.size"),
            format!("{} {}", ifd.size().0, ifd.size().1),
        );
        let (bw, bh) = ifd.layout().block_size();
        o.insert(format!("{p}.block"), format!("{bw} {bh}"));
        if let Some(t) = transform_str(ifd) {
            o.insert(format!("{p}.transform"), t);
        }
        o.insert(
            format!("{p}.epsg"),
            g.index().epsg().map_or("none".into(), |e| e.to_string()),
        );
        blocks(&mut o, &p, ifd);
    }
    o
}

fn same_float(x: f64, y: f64) -> bool {
    if x.is_nan() && y.is_nan() {
        return true;
    }
    if x == y {
        return true;
    }
    x.is_finite() && y.is_finite() && (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0)
}

/// Equal as strings, or as space-separated numeric tokens where integer tokens must match
/// exactly and floating-point tokens must match within a relative `1e-9` for finite values
/// (with `NaN == NaN` and `±inf` matching only identically signed infinity).
fn same(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (ta, tb): (Vec<_>, Vec<_>) = (a.split(' ').collect(), b.split(' ').collect());
    ta.len() == tb.len()
        && ta.iter().zip(&tb).all(|(x, y)| {
            if x == y {
                return true;
            }
            if let (Ok(ix), Ok(iy)) = (x.parse::<i128>(), y.parse::<i128>()) {
                return ix == iy;
            }
            match (x.parse::<f64>(), y.parse::<f64>()) {
                (Ok(fx), Ok(fy)) => same_float(fx, fy),
                _ => false,
            }
        })
}

fn is_float_field(key: &str) -> bool {
    key == "nodata"
        || key.ends_with(".scale")
        || key.ends_with(".offset")
        || key.ends_with(".transform")
}

fn same_field(key: &str, want: &str, got: &str) -> bool {
    if is_float_field(key) {
        same(want, got)
    } else {
        want == got
    }
}

fn compare(name: &str, expect: &Fields, actual: &Fields, partial: bool) -> String {
    let mut report = String::new();
    for (k, want) in expect {
        match actual.get(k) {
            Some(got) if same_field(k, want, got) => {}
            Some(got) => {
                let _ = writeln!(report, "  {name}: {k}: oracle={want:?} cog-header={got:?}");
            }
            None => {
                let _ = writeln!(
                    report,
                    "  {name}: {k}: oracle={want:?} cog-header=<missing>"
                );
            }
        }
    }
    if !partial {
        for k in actual.keys().filter(|k| !expect.contains_key(*k)) {
            // Fields the oracle has no opinion on (e.g. GDAL does not report them) are fine
            // except block tables, which must match exactly in both directions.
            if k.contains(".tile.") {
                let _ = writeln!(
                    report,
                    "  {name}: {k}: oracle=<missing> cog-header={:?}",
                    actual[k]
                );
            }
        }
    }
    report
}

#[test]
fn differential_oracle() {
    let Some(dir) = std::env::var_os("COG_ORACLE_DIR") else {
        eprintln!("COG_ORACLE_DIR not set; skipping differential oracle (see oracle/run.sh)");
        return;
    };
    let dir = Path::new(&dir);
    let mut names: Vec<_> = fs::read_dir(dir)
        .expect("COG_ORACLE_DIR must exist")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let n = e.file_name().into_string().ok()?;
            n.strip_suffix(".expect").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no *.expect files in {}", dir.display());

    let mut failures = String::new();
    for name in &names {
        let bytes = fs::read(dir.join(format!("{name}.tif"))).expect("fixture .tif");
        let text = fs::read_to_string(dir.join(format!("{name}.expect"))).expect("expect");
        let mut expect = Fields::new();
        for line in text.lines() {
            let (k, v) = line.split_once('\t').unwrap_or((line, ""));
            expect.insert(k.to_owned(), v.to_owned());
        }
        let mode = expect.remove("mode").expect("mode line");
        let actual = match mode.as_str() {
            "cog" => match parse_cog(&bytes) {
                Ok(i) => actual_cog(&i),
                Err(e) => {
                    let _ = writeln!(failures, "  {name}: parse_cog failed: {e}");
                    continue;
                }
            },
            _ => actual_grids(&bytes),
        };
        failures += &compare(name, &expect, &actual, mode == "grids_partial");
    }
    eprintln!("compared {} fixtures", names.len());
    assert!(failures.is_empty(), "oracle mismatches:\n{failures}");
}

#[test]
fn issue_42_oracle_same_rejects_off_by_one_offsets_and_inf_vs_finite() {
    assert!(
        !same("1000000000 4096", "1000000001 4096"),
        "same() must not accept off-by-1 integer byte offsets"
    );
    assert!(
        !same("inf", "123"),
        "same() must not compare inf == finite as true"
    );
    assert!(
        !same("inf", "-inf"),
        "same() must not compare inf == -inf as true"
    );
}

#[test]
fn oracle_comparator_type_aware_edge_cases() {
    // Exact integer comparison even above 2^53 (BigTIFF offsets).
    assert!(same("9007199254740993 4096", "9007199254740993 4096"));
    assert!(!same("9007199254740992 4096", "9007199254740993 4096"));
    assert!(!same("18446744073709551614 1", "18446744073709551615 1"));

    // Special float values.
    assert!(same("nan", "NaN"));
    assert!(!same("nan", "0.0"));
    assert!(!same("nan", "inf"));
    assert!(same("inf", "inf"));
    assert!(same("-inf", "-inf"));
    assert!(!same("-inf", "123.0"));

    // Finite float tolerance preserved.
    assert!(same("500000.0 0.5", "500000.0000001 0.5"));
    assert!(!same("500000.0 0.5", "500001.0 0.5"));

    // Field-aware comparison rejects float-formatted or approximate values on non-float fields.
    assert!(!same_field(
        "level.0.tile.0.0.0",
        "1000000000 4096",
        "1000000001 4096"
    ));
    assert!(!same_field(
        "level.0.tile.0.0.0",
        "1000000000 4096",
        "1000000000.0 4096"
    ));
    assert!(!same_field("band.0.description", "1.0", "1.0000000001"));
    assert!(same_field("nodata", "nan", "NaN"));
    assert!(same_field(
        "level.0.transform",
        "500000.0 0.5",
        "500000.0000001 0.5"
    ));
    assert!(!same_field("band.0.scale", "inf", "123.0"));
}
