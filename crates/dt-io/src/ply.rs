//! PLY vertices: ASCII and both binary byte orders, any property order.

use crate::PointCloud;
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Kind {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => bail!("PLY property type {name:?}"),
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn read(self, b: &[u8], big: bool) -> f64 {
        // Little-endian copy of the value's bytes.
        let mut v = [0u8; 8];
        let n = self.size();
        v[..n].copy_from_slice(&b[..n]);
        if big {
            v[..n].reverse();
        }
        let w = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        match self {
            Self::I8 => v[0] as i8 as f64,
            Self::U8 => v[0] as f64,
            Self::I16 => w as u16 as i16 as f64,
            Self::U16 => w as u16 as f64,
            Self::I32 => w as i32 as f64,
            Self::U32 => w as f64,
            Self::F32 => f32::from_bits(w) as f64,
            Self::F64 => f64::from_le_bytes(v),
        }
    }
}

struct Property {
    name: String,
    kind: Kind,
    offset: usize,
}

pub fn read(bytes: &[u8]) -> Result<PointCloud> {
    let mut at = 0;
    let mut line = || -> Result<&str> {
        let rest = bytes.get(at..).unwrap_or_default();
        let n = rest.iter().position(|b| *b == b'\n').context("PLY header has no end")?;
        at += n + 1;
        Ok(std::str::from_utf8(&rest[..n])
            .context("PLY header is not text")?
            .trim())
    };
    ensure!(line()? == "ply", "not a PLY file");
    let mut format = String::new();
    let mut props: Vec<Property> = Vec::new();
    let mut count = 0usize;
    let mut stride = 0usize;
    let mut element = String::new();
    loop {
        let l = line()?;
        let mut w = l.split_whitespace();
        match w.next() {
            Some("format") => format = w.next().unwrap_or_default().into(),
            Some("element") => {
                let name = w.next().unwrap_or_default();
                // Elements after the vertices are never reached; one before them would shift them.
                ensure!(
                    name == "vertex" || element == "vertex" || count > 0,
                    "PLY element {name:?} comes before the vertices"
                );
                if name == "vertex" {
                    count = w.next().unwrap_or_default().parse().context("PLY vertex count")?;
                }
                element = name.into();
            }
            Some("property") if element == "vertex" => {
                let kind = w.next().unwrap_or_default();
                ensure!(kind != "list", "PLY vertices with list properties");
                let kind = Kind::parse(kind)?;
                props.push(Property {
                    name: w.next().unwrap_or_default().to_ascii_lowercase(),
                    kind,
                    offset: stride,
                });
                stride += kind.size();
            }
            Some("end_header") => break,
            _ => {}
        }
    }
    let body = &bytes[at..];
    let find = |names: &[&str]| props.iter().position(|p| names.contains(&p.name.as_str()));
    ensure!(
        find(&["f_dc_0"]).is_none(),
        "this PLY holds trained Gaussian splats, not a point cloud; splat files are not supported yet"
    );
    let xyz = [find(&["x"]), find(&["y"]), find(&["z"])];
    let [Some(x), Some(y), Some(z)] = xyz else {
        bail!("PLY vertices have no x, y and z");
    };
    let rgb = match (
        find(&["red", "r", "diffuse_red"]),
        find(&["green", "g", "diffuse_green"]),
        find(&["blue", "b", "diffuse_blue"]),
    ) {
        (Some(r), Some(g), Some(b)) => Some([r, g, b]),
        _ => None,
    };
    let intensity = find(&["intensity", "scalar_intensity", "reflectance"]);
    let class = find(&["classification", "scalar_classification", "class", "label"]);

    let mut out = PointCloud::default();
    let mut push = |get: &dyn Fn(usize) -> f64| {
        out.positions.push([get(x), get(y), get(z)]);
        if let Some(c) = rgb {
            out.rgb.push(c.map(|i| match props[i].kind {
                Kind::F32 | Kind::F64 => (get(i).clamp(0.0, 1.0) * 255.0).round() as u8,
                Kind::U16 => (get(i) / 257.0).round() as u8,
                _ => get(i).clamp(0.0, 255.0) as u8,
            }));
        }
        if let Some(i) = intensity {
            out.intensity.push(get(i) as f32);
        }
        if let Some(i) = class {
            out.class.push(get(i).clamp(0.0, 255.0) as u8);
        }
    };
    match format.as_str() {
        "ascii" => {
            let text = std::str::from_utf8(body).context("ASCII PLY is not text")?;
            let mut row = Vec::with_capacity(props.len());
            for l in text.lines().take(count) {
                row.clear();
                for v in l.split_whitespace().take(props.len()) {
                    row.push(v.parse::<f64>().with_context(|| format!("PLY value {v:?}"))?);
                }
                ensure!(row.len() == props.len(), "PLY vertex with {} values", row.len());
                push(&|i| row[i]);
            }
        }
        "binary_little_endian" | "binary_big_endian" => {
            let big = format == "binary_big_endian";
            let need = count.checked_mul(stride).context("PLY vertex count")?;
            let body = body.get(..need).context("PLY file truncated")?;
            for rec in body.chunks_exact(stride) {
                push(&|i| props[i].kind.read(&rec[props[i].offset..], big));
            }
        }
        f => bail!("PLY format {f:?}"),
    }
    ensure!(
        out.positions.len() == count,
        "PLY file has {} of {count} vertices",
        out.positions.len()
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "element vertex 2\nproperty double x\nproperty float y\nproperty short z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nelement face 0\nproperty list uchar int vertex_indices\nend_header\n";

    #[test]
    fn ascii_and_both_byte_orders_agree() {
        let want: [([f64; 3], [u8; 3]); 2] = [([500_000.125, 2.5, -3.0], [1, 2, 3]), ([7.0, -8.0, 9.0], [4, 5, 6])];
        let ascii = format!("ply\nformat ascii 1.0\n{HEADER}500000.125 2.5 -3 1 2 3\n7 -8 9 4 5 6\n");
        let mut files = vec![ascii.into_bytes()];
        for big in [false, true] {
            let name = if big {
                "binary_big_endian"
            } else {
                "binary_little_endian"
            };
            let mut f = format!("ply\nformat {name} 1.0\n{HEADER}").into_bytes();
            for (p, c) in want {
                let (x, y, z) = (p[0], p[1] as f32, p[2] as i16);
                if big {
                    f.extend(x.to_be_bytes());
                    f.extend(y.to_be_bytes());
                    f.extend(z.to_be_bytes());
                } else {
                    f.extend(x.to_le_bytes());
                    f.extend(y.to_le_bytes());
                    f.extend(z.to_le_bytes());
                }
                f.extend(c);
            }
            files.push(f);
        }
        for f in files {
            let c = read(&f).unwrap();
            assert_eq!(c.positions, want.map(|w| w.0));
            assert_eq!(c.rgb, want.map(|w| w.1));
            assert!(c.intensity.is_empty() && c.class.is_empty());
        }
    }

    #[test]
    fn refuses_splats_and_truncated_files() {
        let splat = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nproperty float f_dc_0\nend_header\n0 0 0 1\n";
        assert!(
            read(splat.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("trained Gaussian splats")
        );
        let short = "ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\nend_header\n0 0 0\n";
        assert!(read(short.as_bytes()).is_err());
    }
}
