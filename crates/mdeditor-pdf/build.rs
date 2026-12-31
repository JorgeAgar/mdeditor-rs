use flate2::read::ZlibDecoder;
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

const BUNDLED_FONTS: &[(&str, &str)] = &[
    (
        "assets/fonts/LibertinusSerif-Regular.otf.zlib",
        "LibertinusSerif-Regular.otf",
    ),
    (
        "assets/fonts/LibertinusSerif-Bold.otf.zlib",
        "LibertinusSerif-Bold.otf",
    ),
    (
        "assets/fonts/LibertinusSerif-Italic.otf.zlib",
        "LibertinusSerif-Italic.otf",
    ),
    (
        "assets/fonts/LibertinusSerif-BoldItalic.otf.zlib",
        "LibertinusSerif-BoldItalic.otf",
    ),
    ("assets/fonts/DejaVuSansMono.ttf.zlib", "DejaVuSansMono.ttf"),
    (
        "assets/fonts/DejaVuSansMono-Bold.ttf.zlib",
        "DejaVuSansMono-Bold.ttf",
    ),
    (
        "assets/fonts/DejaVuSansMono-Oblique.ttf.zlib",
        "DejaVuSansMono-Oblique.ttf",
    ),
    (
        "assets/fonts/DejaVuSansMono-BoldOblique.ttf.zlib",
        "DejaVuSansMono-BoldOblique.ttf",
    ),
];

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set"));
    for &(src, dst) in BUNDLED_FONTS {
        println!("cargo:rerun-if-changed={src}");
        let src_path = Path::new(src);
        let dst_path = out_dir.join(dst);
        let up_to_date = fs::metadata(src_path)
            .and_then(|s| s.modified())
            .ok()
            .zip(fs::metadata(&dst_path).and_then(|d| d.modified()).ok())
            .is_some_and(|(src_m, dst_m)| dst_m >= src_m);
        if up_to_date {
            continue;
        }
        let compressed = fs::read(src_path).expect("bundled zlib font exists");
        let mut decoder = ZlibDecoder::new(compressed.as_slice());
        let mut raw = Vec::with_capacity(compressed.len() * 2);
        decoder
            .read_to_end(&mut raw)
            .expect("bundled zlib font is valid");
        fs::write(&dst_path, raw).expect("write decompressed bundled font");
    }
}
