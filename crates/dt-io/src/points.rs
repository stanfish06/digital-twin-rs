//! Reads point cloud files in blocks, so that a file can be larger than memory.

use anyhow::{Context, Result, bail};
use std::path::Path;

/// Position of a point the file marks as invalid. It stays in the list, so that indices match the
/// file, and gets no disk.
const MISSING: [f64; 3] = [f64::NAN; 3];

/// Color of a point without one in a file whose other points have some.
pub const NO_COLOR: [u16; 3] = [128; 3];

/// Points per block.
const BLOCK: usize = 1 << 20;

/// Points in source coordinates. A missing intensity is NaN. Attribute lists are empty or as long as
/// `positions`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointCloud {
    pub positions: Vec<[f64; 3]>,
    /// 8-bit values, or 16-bit ones of a LAS file.
    pub rgb: Vec<[u16; 3]>,
    pub intensity: Vec<f32>,
    pub class: Vec<u8>,
    /// The format has these fields in every file, so one that is zero throughout was never measured.
    pub fixed_fields: bool,
}

/// Hands the points of a LAS, LAZ, E57 or PLY file, chosen by extension, to `each` block by block,
/// in the order of the file.
pub fn read_blocks(path: &Path, each: &mut dyn FnMut(PointCloud) -> Result<()>) -> Result<()> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "las" | "laz" => read_las(path, each),
        "e57" => read_e57(path, each),
        "ply" => std::fs::read(path)
            .map_err(Into::into)
            .and_then(|b| crate::ply::read(&b))
            .and_then(each),
        _ => bail!("{}: point clouds are .las, .laz, .e57 or .ply", path.display()),
    }
    .with_context(|| format!("reading {}", path.display()))
}

/// ASPRS classes of returns the producer marked as noise (low and high).
const LAS_NOISE: [u8; 2] = [7, 18];

fn read_las(path: &Path, each: &mut dyn FnMut(PointCloud) -> Result<()>) -> Result<()> {
    let mut reader = las::Reader::from_path(path)?;
    loop {
        let block = reader.read_points(BLOCK as u64)?;
        if block.is_empty() {
            return Ok(());
        }
        let mut out = PointCloud {
            positions: block
                .x()
                .zip(block.y())
                .zip(block.z())
                .map(|((x, y), z)| [x, y, z])
                .collect(),
            rgb: block.rgb().into_iter().flatten().map(|(r, g, b)| [r, g, b]).collect(),
            intensity: block.intensity().map(f32::from).collect(),
            class: block.classification().collect(),
            fixed_fields: true,
        };
        for (p, _) in out
            .positions
            .iter_mut()
            .zip(&out.class)
            .filter(|(_, c)| LAS_NOISE.contains(c))
        {
            *p = MISSING;
        }
        each(out)?;
    }
}

/// Every scan of the file, each moved by its pose into the common frame.
fn read_e57(path: &Path, each: &mut dyn FnMut(PointCloud) -> Result<()>) -> Result<()> {
    let mut reader = e57::E57Reader::from_file(path)?;
    for pc in reader.pointclouds() {
        let mut points = reader.pointcloud_simple(&pc)?;
        // As in the file: the reader would make up grey colors, and scale intensities of a file
        // that states no limits by the range of f32.
        points.intensity_to_color(false);
        points.normalize_intensity(false);
        let mut points = points.peekable();
        while points.peek().is_some() {
            let mut out = PointCloud::default();
            // Single points can lack an attribute that others have, and so can whole blocks.
            let (mut colored, mut measured) = (false, false);
            for p in points.by_ref().take(BLOCK) {
                let p = p?;
                out.positions.push(match p.cartesian {
                    e57::CartesianCoordinate::Valid { x, y, z } => [x, y, z],
                    // A ray that hit nothing.
                    _ => MISSING,
                });
                colored |= p.color.is_some();
                measured |= p.intensity.is_some();
                out.rgb.push(p.color.map_or(NO_COLOR, |c| {
                    [c.red, c.green, c.blue].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u16)
                }));
                out.intensity.push(p.intensity.unwrap_or(f32::NAN));
            }
            if !colored {
                out.rgb.clear();
            }
            if !measured {
                out.intensity.clear();
            }
            each(out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use e57::{Record, RecordDataType, RecordName, RecordValue};

    /// Writes 4 points with an intensity without limits and, with `color`, colors of which the
    /// third is marked invalid; reads them back.
    fn e57_file(name: &str, color: bool) -> PointCloud {
        let path = std::env::temp_dir().join(format!("dt-io-{}-{name}.e57", std::process::id()));
        let mut file = e57::E57Writer::from_file(&path, "file").unwrap();
        let mut fields = vec![
            Record::CARTESIAN_X_F64,
            Record::CARTESIAN_Y_F64,
            Record::CARTESIAN_Z_F64,
            Record {
                name: RecordName::Intensity,
                data_type: RecordDataType::Single { min: None, max: None },
            },
        ];
        if color {
            fields.extend([Record::COLOR_RED_U8, Record::COLOR_GREEN_U8, Record::COLOR_BLUE_U8]);
            fields.push(Record {
                name: RecordName::IsColorInvalid,
                data_type: RecordDataType::Integer { min: 0, max: 1 },
            });
        }
        let mut points = file.add_pointcloud("points", fields).unwrap();
        for i in 0..4 {
            let mut p = vec![RecordValue::Double(i as f64); 3];
            p.push(RecordValue::Single(i as f32 * 100.0));
            if color {
                p.extend([10, 20, 30].map(RecordValue::Integer));
                p.push(RecordValue::Integer((i == 2) as i64));
            }
            points.add_point(p).unwrap();
        }
        points.finalize().unwrap();
        file.finalize().unwrap();
        let mut blocks = Vec::new();
        let read = read_blocks(&path, &mut |b| {
            blocks.push(b);
            Ok(())
        });
        std::fs::remove_file(&path).unwrap();
        read.unwrap();
        assert_eq!(blocks.len(), 1);
        blocks.remove(0)
    }

    #[test]
    fn e57_attributes_are_those_of_the_file() {
        let grey = e57_file("intensity", false);
        assert!(grey.rgb.is_empty(), "no colors made up from intensity");
        assert_eq!(grey.intensity, [0.0, 100.0, 200.0, 300.0]);
        let colored = e57_file("color", true);
        assert_eq!(colored.rgb, [[10, 20, 30], [10, 20, 30], NO_COLOR, [10, 20, 30]]);
    }
}
