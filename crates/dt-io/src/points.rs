//! Point cloud files to one in-memory form.

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

/// Position of a point the file marks as invalid. It stays in the list, so that indices match the
/// file, and gets no disk.
const MISSING: [f64; 3] = [f64::NAN; 3];

/// Color of a point without one in a file whose other points have some.
const NO_COLOR: [u8; 3] = [128; 3];

/// Points in source coordinates. A missing intensity is NaN. Attribute lists are empty or as long as `positions`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointCloud {
    pub positions: Vec<[f64; 3]>,
    pub rgb: Vec<[u8; 3]>,
    pub intensity: Vec<f32>,
    pub class: Vec<u8>,
}

/// Reads a LAS, LAZ, E57 or PLY file, chosen by extension.
pub fn read_points(path: &Path) -> Result<PointCloud> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let cloud = match ext.as_str() {
        "las" | "laz" => read_las(path),
        "e57" => read_e57(path),
        "ply" => std::fs::read(path)
            .map_err(Into::into)
            .and_then(|b| crate::ply::read(&b)),
        _ => bail!("{}: point clouds are .las, .laz, .e57 or .ply", path.display()),
    }
    .with_context(|| format!("reading {}", path.display()))?;
    let n = cloud.positions.len();
    ensure!(n > 0, "{} has no points", path.display());
    ensure!(
        u32::try_from(n).is_ok(),
        "{} has {n} points, more than 32-bit indices reach",
        path.display()
    );
    Ok(cloud)
}

/// ASPRS classes of returns the producer marked as noise (low and high).
const LAS_NOISE: [u8; 2] = [7, 18];

fn read_las(path: &Path) -> Result<PointCloud> {
    const BLOCK: u64 = 1 << 20;
    let mut reader = las::Reader::from_path(path)?;
    let mut out = PointCloud::default();
    let mut wide: Vec<(u16, u16, u16)> = Vec::new();
    loop {
        let block = reader.read_points(BLOCK)?;
        if block.is_empty() {
            break;
        }
        let xyz = block.x().zip(block.y()).zip(block.z()).map(|((x, y), z)| [x, y, z]);
        out.positions.extend(xyz);
        out.intensity.extend(block.intensity().map(f32::from));
        out.class.extend(block.classification());
        wide.extend(block.rgb().into_iter().flatten());
    }
    for (p, _) in out
        .positions
        .iter_mut()
        .zip(&out.class)
        .filter(|(_, c)| LAS_NOISE.contains(c))
    {
        *p = MISSING;
    }
    if wide.len() == out.positions.len() {
        // LAS color is 16-bit, but some writers store 8-bit values in it.
        let shift = if wide.iter().all(|(r, g, b)| *r.max(g).max(b) < 256) {
            0
        } else {
            8
        };
        out.rgb = wide
            .iter()
            .map(|(r, g, b)| [*r, *g, *b].map(|v| (v >> shift) as u8))
            .collect();
    }
    // The fields always exist; all zero means the scanner wrote none.
    if out.intensity.iter().all(|v| *v == 0.0) {
        out.intensity.clear();
    }
    if out.class.iter().all(|c| *c == 0) {
        out.class.clear();
    }
    if out.rgb.iter().flatten().all(|c| *c == 0) {
        out.rgb.clear();
    }
    Ok(out)
}

/// Every scan of the file, each moved by its pose into the common frame.
fn read_e57(path: &Path) -> Result<PointCloud> {
    let mut reader = e57::E57Reader::from_file(path)?;
    let mut out = PointCloud::default();
    let (mut colored, mut measured) = (false, false);
    for pc in reader.pointclouds() {
        let mut points = reader.pointcloud_simple(&pc)?;
        // As in the file: the reader would make up grey colors, and scale intensities of a file
        // that states no limits by the range of f32.
        points.intensity_to_color(false);
        points.normalize_intensity(false);
        for p in points {
            let p = p?;
            out.positions.push(match p.cartesian {
                e57::CartesianCoordinate::Valid { x, y, z } => [x, y, z],
                // A ray that hit nothing.
                _ => MISSING,
            });
            // Single points and whole scans can lack an attribute that others have.
            colored |= p.color.is_some();
            measured |= p.intensity.is_some();
            out.rgb.push(p.color.map_or(NO_COLOR, |c| {
                [c.red, c.green, c.blue].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            }));
            out.intensity.push(p.intensity.unwrap_or(f32::NAN));
        }
    }
    if !colored {
        out.rgb.clear();
    }
    if !measured {
        out.intensity.clear();
    }
    Ok(out)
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
        let cloud = read_points(&path);
        std::fs::remove_file(&path).unwrap();
        cloud.unwrap()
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
