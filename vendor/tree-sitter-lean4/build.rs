//! Build the checked-in parser without requiring Node or the Tree-sitter CLI.
use flate2::read::GzDecoder;
use std::{env, fs::File, io, path::PathBuf};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=src/parser.c.gz");
    println!("cargo:rerun-if-changed=src/scanner.c");
    println!("cargo:rerun-if-changed=src/tree_sitter");

    let parser = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("parser.c");
    let mut source = GzDecoder::new(File::open("src/parser.c.gz")?);
    io::copy(&mut source, &mut File::create(&parser)?)?;
    // The generated symbol table uses narrow C strings for Unicode operators.
    // Tree-sitter looks up their names by UTF-8 bytes, even on Windows.
    let mut build = cc::Build::new();
    if build.get_compiler().is_like_msvc() {
        build.flag("/utf-8");
    }
    build
        .include("src")
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-unused-but-set-variable")
        .flag_if_supported("-Wno-trigraphs")
        .file(parser)
        .file("src/scanner.c")
        .compile("tree-sitter-lean4");
    Ok(())
}
