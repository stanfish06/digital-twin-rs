//! PLY vertices: ASCII and both binary byte orders, any property order.

#[cfg(feature = "convert")]
use crate::PointCloud;
use crate::splat::{Builder, SH_C0, SH_COEFFS, Splat, sh_coeffs};
use anyhow::{Context, Result, bail, ensure};
use glam::{Quat, Vec3};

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

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Ascii,
    Binary { big: bool },
}

/// The vertex list of a file whose header has been read.
struct Vertices<'a> {
    format: Format,
    /// See `trained_antialiased`.
    antialiased: bool,
    props: Vec<Property>,
    count: usize,
    stride: usize,
    body: &'a [u8],
}

/// What a header comment says about training with a filter that dims splats smaller than a pixel:
/// Postshot writes `postshot.anti_aliasing=1`, Brush and splat-transform `SplatRenderMode: mip`.
fn trained_antialiased(comment: &str) -> Option<bool> {
    let c = comment.trim().to_ascii_lowercase();
    let value = |key: &str| c.strip_prefix(key).map(str::trim);
    match (value("splatrendermode:"), value("postshot.anti_aliasing=")) {
        (Some("mip"), _) | (_, Some("1")) => Some(true),
        (Some("default" | "2dgs"), _) | (_, Some("0")) => Some(false),
        _ => None,
    }
}

/// Splats of degree 4 have 87. Looking up names is quadratic in this.
const MAX_PROPERTIES: usize = 1024;

fn parse(bytes: &[u8]) -> Result<Vertices<'_>> {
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
    let mut format = None;
    let mut antialiased = false;
    let mut props: Vec<Property> = Vec::new();
    let mut count = 0usize;
    let mut stride = 0usize;
    let mut element = String::new();
    loop {
        let l = line()?;
        let mut w = l.split_whitespace();
        match w.next() {
            Some("format") => {
                format = Some(match w.next().unwrap_or_default() {
                    "ascii" => Format::Ascii,
                    "binary_little_endian" => Format::Binary { big: false },
                    "binary_big_endian" => Format::Binary { big: true },
                    f => bail!("PLY format {f:?}"),
                });
            }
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
                ensure!(
                    props.len() < MAX_PROPERTIES,
                    "more than {MAX_PROPERTIES} properties per PLY vertex"
                );
                props.push(Property {
                    name: w.next().unwrap_or_default().to_ascii_lowercase(),
                    kind,
                    offset: stride,
                });
                stride += kind.size();
            }
            // The last comment that says it counts, as in the tools that write them.
            Some("comment") => antialiased = trained_antialiased(&l["comment".len()..]).unwrap_or(antialiased),
            Some("end_header") => break,
            _ => {}
        }
    }
    Ok(Vertices {
        format: format.context("PLY header names no format")?,
        antialiased,
        props,
        count,
        stride,
        body: &bytes[at..],
    })
}

impl Vertices<'_> {
    fn find(&self, names: &[&str]) -> Option<usize> {
        self.props.iter().position(|p| names.contains(&p.name.as_str()))
    }

    fn need(&self, name: &str) -> Result<usize> {
        self.find(&[name])
            .with_context(|| format!("PLY vertices have no {name}"))
    }

    /// Calls `visit` for every vertex with a function that returns a property by its index.
    fn each(&self, mut visit: impl FnMut(&dyn Fn(usize) -> f64) -> Result<()>) -> Result<()> {
        let props = &self.props;
        match self.format {
            Format::Ascii => {
                let text = std::str::from_utf8(self.body).context("ASCII PLY is not text")?;
                let mut row = Vec::with_capacity(props.len());
                let mut seen = 0;
                for l in text.lines().take(self.count) {
                    row.clear();
                    for v in l.split_whitespace().take(props.len()) {
                        row.push(v.parse::<f64>().with_context(|| format!("PLY value {v:?}"))?);
                    }
                    ensure!(row.len() == props.len(), "PLY vertex with {} values", row.len());
                    visit(&|i| row[i])?;
                    seen += 1;
                }
                ensure!(seen == self.count, "PLY file has {seen} of {} vertices", self.count);
            }
            Format::Binary { big } => {
                let need = self.count.checked_mul(self.stride).context("PLY vertex count")?;
                let body = self.body.get(..need).context("PLY file truncated")?;
                for rec in body.chunks_exact(self.stride) {
                    visit(&|i| props[i].kind.read(&rec[props[i].offset..], big))?;
                }
            }
        }
        Ok(())
    }
}

/// Splats as the reference 3DGS trainer writes them: logarithmic scales, opacity before the
/// sigmoid, rotations with w first, and coefficients grouped by color channel.
pub fn read_splats(bytes: &[u8]) -> Result<Builder> {
    let v = parse(bytes)?;
    ensure!(
        v.find(&["f_dc_0"]).is_some(),
        "this PLY holds a point cloud, not trained Gaussian splats; name it under `scans`"
    );
    let three =
        |names: [&str; 3]| -> Result<[usize; 3]> { Ok([v.need(names[0])?, v.need(names[1])?, v.need(names[2])?]) };
    let xyz = three(["x", "y", "z"])?;
    let dc = three(["f_dc_0", "f_dc_1", "f_dc_2"])?;
    let scale = three(["scale_0", "scale_1", "scale_2"])?;
    let [rx, ry, rz] = three(["rot_1", "rot_2", "rot_3"])?;
    let rw = v.need("rot_0")?;
    let opacity = v.need("opacity")?;
    let rest: Vec<usize> = (0..).map_while(|k| v.find(&[&format!("f_rest_{k}")])).collect();
    let per_channel = rest.len() / 3;
    let degree = (0..=4)
        .find(|d| sh_coeffs(*d) * 3 == rest.len())
        .with_context(|| format!("PLY splats with {} f_rest values", rest.len()))?;
    let mut out = Builder::new(degree, v.antialiased, false);
    v.each(|get| {
        let vec = |i: [usize; 3]| Vec3::from_array(i.map(|i| get(i) as f32));
        let mut sh = [Vec3::ZERO; SH_COEFFS];
        for (k, c) in sh.iter_mut().enumerate().take(per_channel) {
            *c = vec([rest[k], rest[k + per_channel], rest[k + 2 * per_channel]]);
        }
        out.push(&Splat {
            position: vec(xyz),
            rotation: Quat::from_xyzw(get(rx) as f32, get(ry) as f32, get(rz) as f32, get(rw) as f32),
            scale: vec(scale).exp(),
            opacity: 1.0 / (1.0 + (-get(opacity) as f32).exp()),
            color: vec(dc) * SH_C0 + 0.5,
            sh,
        })
    })?;
    Ok(out)
}

#[cfg(feature = "convert")]
pub fn read(bytes: &[u8]) -> Result<PointCloud> {
    let v = parse(bytes)?;
    ensure!(
        v.find(&["f_dc_0"]).is_none(),
        "this PLY holds trained Gaussian splats, not a point cloud; name it under `splats`"
    );
    let xyz = [v.need("x")?, v.need("y")?, v.need("z")?];
    let rgb = match (
        v.find(&["red", "r", "diffuse_red"]),
        v.find(&["green", "g", "diffuse_green"]),
        v.find(&["blue", "b", "diffuse_blue"]),
    ) {
        (Some(r), Some(g), Some(b)) => Some([r, g, b]),
        _ => None,
    };
    let intensity = v.find(&["intensity", "scalar_intensity", "reflectance"]);
    let class = v.find(&["classification", "scalar_classification", "class", "label"]);
    let mut out = PointCloud::default();
    v.each(|get| {
        out.positions.push(xyz.map(get));
        if let Some(c) = rgb {
            out.rgb.push(c.map(|i| match v.props[i].kind {
                Kind::F32 | Kind::F64 => (get(i).clamp(0.0, 1.0) * 255.0).round() as u16,
                Kind::U16 => (get(i) / 257.0).round() as u16,
                _ => get(i).clamp(0.0, 255.0) as u16,
            }));
        }
        if let Some(i) = intensity {
            out.intensity.push(get(i) as f32);
        }
        if let Some(i) = class {
            out.class.push(get(i).clamp(0.0, 255.0) as u8);
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(all(test, feature = "convert"))]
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
            assert_eq!(c.rgb, want.map(|w| w.1.map(u16::from)));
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
