//! The same splats written as PLY, SPZ and GLB read back equal, and damaged files are refused.

use dt_io::splat::{CHUNK_SPLATS, CUTOFF, SH_C0, SH_COEFFS, ShRotation, Splat, Splats, sh_coeffs};
use glam::{Mat3, Mat4, Quat, Vec3};
use std::io::Write;

fn vec3(rng: &mut fastrand::Rng, half: f32) -> Vec3 {
    Vec3::from_array([0; 3].map(|_| (rng.f32() * 2.0 - 1.0) * half))
}

/// Values inside the range of every format.
fn random_splats(n: usize, degree: u32) -> Vec<Splat> {
    let mut rng = fastrand::Rng::with_seed(7);
    (0..n)
        .map(|_| {
            let mut sh = [Vec3::ZERO; SH_COEFFS];
            for c in sh.iter_mut().take(sh_coeffs(degree)) {
                *c = vec3(&mut rng, 0.9);
            }
            Splat {
                position: vec3(&mut rng, 5.0),
                rotation: Quat::from_xyzw(rng.f32() - 0.5, rng.f32() - 0.5, rng.f32() - 0.5, rng.f32() - 0.5)
                    .normalize(),
                scale: (vec3(&mut rng, 1.5) - 4.0).exp(),
                opacity: 0.05 + 0.9 * rng.f32(),
                color: vec3(&mut rng, 0.45) + 0.5,
                sh,
            }
        })
        .collect()
}

fn ply(splats: &[Splat], degree: u32) -> Vec<u8> {
    let n = sh_coeffs(degree);
    let mut names: Vec<String> = ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"]
        .map(Into::into)
        .into();
    names.extend((0..n * 3).map(|k| format!("f_rest_{k}")));
    names.extend(
        [
            "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ]
        .map(Into::into),
    );
    let mut out = format!(
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
        splats.len()
    );
    for name in names {
        out += &format!("property float {name}\n");
    }
    let mut out = (out + "end_header\n").into_bytes();
    for s in splats {
        let mut row = s.position.to_array().to_vec();
        row.extend([0.0; 3]);
        row.extend(((s.color - 0.5) / SH_C0).to_array());
        for channel in 0..3 {
            row.extend(s.sh[..n].iter().map(|c| c[channel]));
        }
        row.push((s.opacity / (1.0 - s.opacity)).ln());
        row.extend(s.scale.to_array().map(f32::ln));
        // The trainer does not normalize.
        let q = s.rotation;
        row.extend([q.w, q.x, q.y, q.z].map(|v| v * 1.7));
        out.extend(row.iter().flat_map(|v| v.to_le_bytes()));
    }
    out
}

fn spz(splats: &[Splat], degree: u32, version: u32) -> Vec<u8> {
    const BITS: u32 = 12;
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    let mut parts: [Vec<u8>; 6] = Default::default();
    for s in splats {
        for v in s.position.to_array() {
            if version == 1 {
                parts[0].extend(half::f16::from_f32(v).to_le_bytes());
            } else {
                parts[0].extend(&((v * (1 << BITS) as f32).round() as i32).to_le_bytes()[..3]);
            }
        }
        parts[1].push(byte(s.opacity * 255.0));
        parts[2].extend(
            ((s.color - 0.5) / SH_C0 * 0.15 + 0.5)
                .to_array()
                .map(|v| byte(v * 255.0)),
        );
        parts[3].extend(s.scale.to_array().map(|v| byte((v.ln() + 10.0) * 16.0)));
        let q = s.rotation.to_array();
        if version < 3 {
            let sign = q[3].signum();
            parts[4].extend([0, 1, 2].map(|k| byte((q[k] * sign + 1.0) * 127.5)));
        } else {
            let largest = (0..4).max_by(|a, b| q[*a].abs().total_cmp(&q[*b].abs())).unwrap();
            let mut packed = largest as u32;
            for i in (0..4).filter(|i| *i != largest) {
                let negative = (q[i] < 0.0) != (q[largest] < 0.0);
                let size = (q[i].abs() * std::f32::consts::SQRT_2 * 511.0).round() as u32;
                packed = packed << 10 | (negative as u32) << 9 | size.min(511);
            }
            parts[4].extend(packed.to_le_bytes());
        }
        for c in &s.sh[..sh_coeffs(degree)] {
            parts[5].extend(c.to_array().map(|v| byte(v * 128.0 + 128.0)));
        }
    }
    let streams = parts.iter().filter(|p| !p.is_empty()).count() as u8;
    let mut out = b"NGSP".to_vec();
    out.extend(version.to_le_bytes());
    out.extend((splats.len() as u32).to_le_bytes());
    out.extend([degree as u8, BITS as u8, 0, if version == 4 { streams } else { 0 }]);
    if version == 4 {
        out.extend(32u32.to_le_bytes());
        out.resize(32, 0);
        let packed = parts
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| {
                let level = ruzstd::encoding::CompressionLevel::Fastest;
                (ruzstd::encoding::compress_to_vec(p.as_slice(), level), p.len())
            })
            .collect::<Vec<_>>();
        for (p, size) in &packed {
            out.extend((p.len() as u64).to_le_bytes());
            out.extend((*size as u64).to_le_bytes());
        }
        out.extend(packed.into_iter().flat_map(|(p, _)| p));
        return out;
    }
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&out).unwrap();
    for p in parts {
        z.write_all(&p).unwrap();
    }
    z.finish().unwrap()
}

/// All attributes interleaved in one buffer view, under a node with the given JSON.
fn glb(splats: &[Splat], degree: u32, node: &str) -> Vec<u8> {
    let mut names = vec![("POSITION".to_string(), 3)];
    for (name, n) in [("ROTATION", 4), ("SCALE", 3), ("OPACITY", 1), ("SH_DEGREE_0_COEF_0", 3)] {
        names.push((format!("KHR_gaussian_splatting:{name}"), n));
    }
    for d in 1..=degree {
        names.extend((0..2 * d + 1).map(|c| (format!("KHR_gaussian_splatting:SH_DEGREE_{d}_COEF_{c}"), 3)));
    }
    let mut bin = Vec::new();
    for s in splats {
        let mut row = s.position.to_array().to_vec();
        row.extend(s.rotation.to_array());
        row.extend(s.scale.to_array());
        row.push(s.opacity);
        row.extend(((s.color - 0.5) / SH_C0).to_array());
        row.extend(s.sh[..sh_coeffs(degree)].iter().flat_map(|c| c.to_array()));
        bin.extend(row.iter().flat_map(|v| v.to_le_bytes()));
    }
    let stride: usize = names.iter().map(|(_, n)| n * 4).sum();
    let mut at = 0;
    let (mut accessors, mut attributes) = (Vec::new(), serde_json::Map::new());
    for (i, (name, n)) in names.into_iter().enumerate() {
        attributes.insert(name, i.into());
        accessors.push(serde_json::json!({
            "bufferView": 0, "byteOffset": at, "componentType": 5126, "count": splats.len(),
            "type": (["SCALAR", "", "VEC3", "VEC4"][n - 1]),
        }));
        at += n * 4;
    }
    let mut node: serde_json::Value = serde_json::from_str(node).unwrap();
    node["mesh"] = 0.into();
    let mut json = serde_json::json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0] }],
        // The splats sit under a parent, so transforms have to be combined.
        "nodes": [{ "children": [1], "translation": [1.0, 2.0, 3.0] }, node],
        "meshes": [{ "primitives": [{ "mode": 0, "attributes": attributes, "extensions": {
            "KHR_gaussian_splatting": { "kernel": "ellipse", "colorSpace": "srgb_rec709_display" } } }] }],
        "accessors": accessors,
        "bufferViews": [{ "buffer": 0, "byteLength": bin.len(), "byteStride": stride }],
        "buffers": [{ "byteLength": bin.len() }],
    })
    .to_string()
    .into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut out = b"glTF".to_vec();
    out.extend(2u32.to_le_bytes());
    out.extend(((12 + 16 + json.len() + bin.len()) as u32).to_le_bytes());
    for (kind, data) in [(b"JSON", &json), (b"BIN\0", &bin)] {
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(kind);
        out.extend(data);
    }
    out
}

/// Allowed errors: position in meters, rotation in radians, scale as a ratio, the rest absolute.
struct Slack {
    position: f32,
    rotation: f32,
    scale: f32,
    value: f32,
}

fn assert_close(name: &str, read: &Splats, want: &[Splat], slack: Slack) {
    assert_eq!(read.splats.len(), want.len(), "{name}");
    for i in 0..want.len() {
        let (a, b) = (read.unpack(i), &want[read.source[i] as usize]);
        assert!(a.position.distance(b.position) <= slack.position, "{name}: {a:?} {b:?}");
        // Compared as matrices: the angle between close quaternions loses precision.
        let turn = Mat3::from_quat(a.rotation) - Mat3::from_quat(b.rotation);
        let turn = turn.to_cols_array().iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(turn <= slack.rotation, "{name}: rotation off by {turn}");
        assert!(
            (a.scale / b.scale - 1.0).abs().max_element() <= slack.scale,
            "{name}: {a:?} {b:?}"
        );
        assert!((a.opacity - b.opacity).abs() <= slack.value, "{name}: {a:?} {b:?}");
        assert!(
            (a.color - b.color).abs().max_element() <= 2.0 * slack.value,
            "{name}: {a:?} {b:?}"
        );
        for (c, d) in a.sh.iter().zip(&b.sh) {
            assert!((*c - *d).abs().max_element() <= 2.0 * slack.value, "{name}: {c} {d}");
        }
    }
}

#[test]
fn every_format_reads_back() {
    for degree in 0..=3 {
        let want = random_splats(600, degree);
        let read = |b: Vec<u8>| Splats::from_bytes("test", &b).unwrap();
        let fine = || Slack {
            position: 1e-5,
            rotation: 5e-3,
            scale: 1e-3,
            value: 5e-3,
        };
        assert_close("ply", &read(ply(&want, degree)), &want, fine());
        let moved: Vec<Splat> = want
            .iter()
            .map(|s| Splat {
                position: s.position + Vec3::new(1.0, 2.0, 3.0),
                ..*s
            })
            .collect();
        assert_close("glb", &read(glb(&want, degree, "{}")), &moved, fine());
        for version in 1..=4 {
            let slack = Slack {
                position: if version == 1 { 4e-3 } else { 4e-4 },
                rotation: if version < 3 { 0.15 } else { 1e-2 },
                scale: 0.04,
                value: 1e-2,
            };
            let got = read(spz(&want, degree, version));
            assert_eq!((got.degree, got.source_count), (degree, 600));
            assert_close(&format!("spz {version}"), &got, &want, slack);
        }
    }
}

#[test]
fn view_dependent_color_turns_with_the_splats() {
    let want = random_splats(50, 3);
    let turn = Quat::from_euler(glam::EulerRot::XYZ, 0.7, -1.1, 2.3);
    let turned = ShRotation::new(turn);
    let node = serde_json::json!({ "rotation": turn.to_array(), "scale": [2.0, 2.0, 2.0] }).to_string();
    let read = Splats::from_bytes("test", &glb(&want, 3, &node)).unwrap();
    let world = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
        * Mat4::from_scale_rotation_translation(Vec3::splat(2.0), turn, Vec3::ZERO);
    let mut rng = fastrand::Rng::with_seed(3);
    for i in 0..want.len() {
        let (got, s) = (read.unpack(i), &want[read.source[i] as usize]);
        let exact = Splat {
            sh: turned.apply(&s.sh),
            ..*s
        };
        assert!(got.position.distance(world.transform_point3(s.position)) < 1e-4);
        assert!((got.scale / s.scale - 2.0).abs().max_element() < 4e-3);
        for _ in 0..20 {
            let d = vec3(&mut rng, 1.0).normalize();
            let seen = s.color_from(d);
            assert!((exact.color_from(turn * d) - seen).abs().max_element() < 1e-4);
            assert!((got.color_from(turn * d) - seen).abs().max_element() < 0.03);
        }
    }
}

#[test]
fn chunks_cover_every_splat_once_from_most_to_least_visible() {
    let want = random_splats(10_000, 0);
    let s = Splats::from_bytes("test", &ply(&want, 0)).unwrap();
    let mut source = s.source.clone();
    source.sort_unstable();
    assert!(source.into_iter().eq(0..10_000));
    assert_eq!(s.chunks.iter().map(|c| c.count).sum::<u32>(), 10_000);
    for (k, c) in s.chunks.iter().enumerate() {
        assert_eq!(c.first as usize, k * CHUNK_SPLATS);
        let mut last = f32::INFINITY;
        for i in c.first..c.first + c.count {
            let p = s.unpack(i as usize);
            let [a, b, d] = p.scale.to_array();
            let weight = p.opacity * (a * b).max(b * d).max(a * d);
            assert!(weight <= last * 1.0001, "splat {i} is more visible than the one before");
            last = weight;
            for axis in 0..3 {
                let tip = p.rotation * (Vec3::AXES[axis] * p.scale * CUTOFF);
                for q in [p.position + tip, p.position - tip] {
                    let inside = q.cmpge(Vec3::from_array(c.min) - 1e-4) & q.cmple(Vec3::from_array(c.max) + 1e-4);
                    assert!(inside.all(), "splat {i} reaches out of its chunk's box");
                }
            }
        }
    }
}

#[test]
fn broken_and_invisible_splats_keep_the_numbering() {
    let mut want = random_splats(6, 1);
    want[1].opacity = 1e-6;
    want[3].position.x = f32::NAN;
    want[4].rotation = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0);
    let s = Splats::from_bytes("test", &ply(&want, 1)).unwrap();
    let mut source = s.source.clone();
    source.sort_unstable();
    assert_eq!((source, s.source_count), (vec![0, 2, 5], 6));
}

#[test]
fn damaged_files_give_errors() {
    let want = random_splats(40, 1);
    let files = [ply(&want, 1), glb(&want, 1, "{}"), spz(&want, 1, 2), spz(&want, 1, 4)];
    let mut rng = fastrand::Rng::with_seed(11);
    for f in &files {
        for n in 0..f.len() - 1 {
            // The gzip checksum at the end is not needed to read the data.
            let cut = Splats::from_bytes("test", &f[..n]);
            assert!(
                cut.is_err() || f[0] == 0x1f && n >= f.len() - 8,
                "{n} of {} bytes",
                f.len()
            );
        }
        // Changed bytes may still give a valid file. They must not crash the reader.
        for _ in 0..3000 {
            let mut g = f.clone();
            for _ in 0..rng.usize(1..4) {
                let at = if rng.bool() {
                    rng.usize(..g.len())
                } else {
                    rng.usize(..g.len().min(64))
                };
                g[at] = rng.u8(..);
            }
            let _ = Splats::from_bytes("test", &g);
        }
    }
    let mut huge = spz(&want, 1, 4);
    huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(
        Splats::from_bytes("test", &huge)
            .unwrap_err()
            .to_string()
            .contains("more than")
    );
}

/// Run with `cargo test -p dt-io --release -- --ignored --nocapture` once the file is there.
#[test]
#[ignore = "needs assets/scans/seashell/seashell_v4.spz"]
fn reads_the_seashell() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/scans/seashell/seashell_v4.spz"
    );
    let bytes = std::fs::read(path).unwrap();
    let t = std::time::Instant::now();
    let s = Splats::from_bytes("seashell", &bytes).unwrap();
    println!(
        "{:?}, {} of {} splats, degree {}, {} chunks",
        t.elapsed(),
        s.splats.len(),
        s.source_count,
        s.degree,
        s.chunks.len()
    );
    let all: Vec<Splat> = (0..s.splats.len()).map(|i| s.unpack(i)).collect();
    for q in [0.0, 0.01, 0.5, 0.99, 1.0] {
        let at = |f: &dyn Fn(&Splat) -> f32| {
            let mut v: Vec<f32> = all.iter().map(f).collect();
            v.sort_by(f32::total_cmp);
            v[((v.len() - 1) as f32 * q) as usize]
        };
        println!(
            "{q}: x {:.3} y {:.3} z {:.3} size {:.5} opacity {:.3} red {:.2} green {:.2} blue {:.2}",
            at(&|s| s.position.x),
            at(&|s| s.position.y),
            at(&|s| s.position.z),
            at(&|s| s.scale.max_element()),
            at(&|s| s.opacity),
            at(&|s| s.color.x),
            at(&|s| s.color.y),
            at(&|s| s.color.z)
        );
    }
    assert_eq!((s.source_count, s.degree), (193_984, 3));
}

#[test]
fn linear_colors_are_encoded_for_display() {
    let of = |linear| dt_io::splat::Builder::new(0, false, linear).finish("a");
    let gray = glam::Vec3::splat(0.214);
    assert!((of(true).display(gray).x - 0.5).abs() < 0.001);
    assert_eq!(of(false).display(gray), gray);
}

#[test]
fn ply_comments_say_how_the_splats_were_trained() {
    let file = ply(&random_splats(2, 0), 0);
    let read = |comments: &str| {
        let head = b"ply\n".len();
        let with = [&file[..head], comments.as_bytes(), &file[head..]].concat();
        Splats::from_bytes("a.ply", &with).unwrap().antialiased
    };
    assert!(!read(""));
    assert!(!read("comment made by hand\ncomment SplatRenderMode: default\n"));
    assert!(read("comment SplatRenderMode: mip\ncomment made by hand\n"));
    assert!(read("comment postshot.anti_aliasing=1\n"));
    assert!(!read(
        "comment postshot.anti_aliasing=1\ncomment splatrendermode: 2dgs\n"
    ));
}

#[test]
fn indexed_glb_splats_are_refused() {
    let file = glb(&random_splats(3, 0), 0, "{}");
    let end = 20 + u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize;
    let mut json: serde_json::Value = serde_json::from_slice(&file[20..end]).unwrap();
    json["meshes"][0]["primitives"][0]["indices"] = 0.into();
    let mut json = json.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let size = (json.len() as u32).to_le_bytes();
    let indexed = [&file[..12], &size, &file[16..20], &json, &file[end..]].concat();
    let e = Splats::from_bytes("a.glb", &indexed).err().unwrap();
    assert!(e.to_string().contains("index list"), "{e}");
}

#[test]
fn endless_ply_headers_are_refused() {
    let many: String = (0..5000).map(|k| format!("property char f_rest_{k}\n")).collect();
    let file = format!("ply\nformat binary_little_endian 1.0\nelement vertex 1\n{many}end_header\n");
    let e = dt_io::splat::Splats::from_bytes("a.ply", file.as_bytes())
        .err()
        .unwrap();
    assert!(e.to_string().contains("properties"), "{e}");
}
